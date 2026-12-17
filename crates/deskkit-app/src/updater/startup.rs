//! 更新的背景工作：啟動時的復原與清理、「已可安裝」的更新跨重新啟動保存，以及交給更新程式之前的
//! 自我檢查與更新程式複本。全部在背景執行緒執行，UI 執行緒不碰檔案系統。

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

use deskkit_common::semver::Version;
use deskkit_common::ui_copy;
use deskkit_connect::updates::{
    APP_EXE_NAME, StagedUpdate, is_newer, read_bundle_version, staged_tree_digest,
};

use crate::apply_update::{
    self, PENDING_FILE_NAME, RECOVER_DIR_NAME, StartEnv, StartRecovery, UPDATER_DIR_PREFIX,
    UPDATER_MUTEX_NAME, journal_exists, recover_at_start, same_path,
};

/// 新版自我檢查（`--dry-run`）的時限。
const SELF_CHECK_TIMEOUT: Duration = Duration::from_secs(120);
/// `.dkwidget` 暫存資料夾超過這麼久沒有變動才視為殘留（剛拖進來的不會被清掉）。
const STALE_STAGING_AGE: Duration = Duration::from_secs(10 * 60);

/// 交給更新程式前在背景準備好的東西。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedHandoff {
    /// 解開的新版
    pub staged: StagedUpdate,
    /// 更新程式（目前執行檔的暫存複本）
    pub updater_exe: PathBuf,
}

/// 背景準備：以新版的 `--dry-run` 自我檢查、把目前的執行檔複製為更新程式，並記下「已可安裝」
/// （DeskKit 重新開啟後仍可安裝，屆時重新比對內容摘要）。
pub(super) type Prepare =
    std::sync::Arc<dyn Fn(&StagedUpdate, &Path) -> Result<PathBuf, String> + Send + Sync>;

/// 正式的準備流程。
pub(super) fn prepare_handoff(
    staged: &StagedUpdate,
    updates_dir: &Path,
) -> Result<PathBuf, String> {
    run_self_check(staged)?;
    copy_updater(updates_dir).map_err(|err| {
        tracing::warn!(error = %err, "無法準備更新程式");
        ui_copy::UPDATE_ERROR_UPDATER.to_string()
    })
}

/// 以新版的 `--dry-run` 確認它能載入自己的內建套件（逾時即中止）。
fn run_self_check(staged: &StagedUpdate) -> Result<(), String> {
    let exe = staged.root.join(APP_EXE_NAME);
    let mut child = Command::new(&exe)
        .arg("--dry-run")
        .arg("--packages-dir")
        .arg(staged.root.join("packages"))
        .current_dir(&staged.root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| {
            tracing::warn!(error = %e, "無法執行新版本的自我檢查");
            ui_copy::UPDATE_ERROR_SELF_CHECK.to_string()
        })?;
    let deadline = Instant::now() + SELF_CHECK_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                tracing::warn!(code = ?status.code(), "新版本自我檢查失敗");
                return Err(ui_copy::UPDATE_ERROR_SELF_CHECK.to_string());
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(250));
            }
            Ok(None) | Err(_) => {
                let _ = child.kill();
                return Err(ui_copy::UPDATE_ERROR_SELF_CHECK_TIMEOUT.to_string());
            }
        }
    }
}

fn updater_dir_name() -> String {
    apply_update::updater_dir_name(std::process::id())
}

/// 準備更新程式複本的函式（測試注入）。
pub(super) type CopyUpdater = fn(&Path) -> std::io::Result<PathBuf>;

/// 把目前的執行檔複製到 `updates\updater-<pid>\`（更新程式從這裡執行，安裝目錄才能整個改名）。
pub(super) fn copy_updater(updates_dir: &Path) -> std::io::Result<PathBuf> {
    let current_exe = std::env::current_exe()?;
    let dir = updates_dir.join(updater_dir_name());
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    let copy = dir.join(APP_EXE_NAME);
    fs::copy(&current_exe, &copy)?;
    Ok(copy)
}

/// 「已可安裝」的紀錄。
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingInstall {
    version: Version,
    root: PathBuf,
    work_dir: PathBuf,
    digest: String,
}

impl PendingInstall {
    fn to_text(&self) -> String {
        format!(
            "version={}\nroot={}\nwork_dir={}\ndigest={}\n",
            self.version,
            self.root.display(),
            self.work_dir.display(),
            self.digest
        )
    }

    fn parse(text: &str) -> Option<Self> {
        let get = |key: &str| {
            text.lines()
                .filter_map(|l| l.split_once('='))
                .find(|(k, _)| k.trim() == key)
                .map(|(_, v)| v.trim().to_string())
        };
        Some(Self {
            version: Version::parse(&get("version")?).ok()?,
            root: PathBuf::from(get("root")?),
            work_dir: PathBuf::from(get("work_dir")?),
            digest: get("digest")?,
        })
    }
}

fn pending_path(updates_dir: &Path) -> PathBuf {
    updates_dir.join(PENDING_FILE_NAME)
}

/// 記下「已可安裝」（在下載的背景執行緒呼叫）。
pub(super) fn save_pending(updates_dir: &Path, staged: &StagedUpdate) -> std::io::Result<()> {
    let pending = PendingInstall {
        version: staged.version.clone(),
        root: staged.root.clone(),
        work_dir: staged.work_dir.clone(),
        digest: staged_tree_digest(&staged.root)?,
    };
    deskkit_common::atomic_file::write_synced(
        &pending_path(updates_dir),
        pending.to_text().as_bytes(),
    )
}

/// 清掉「已可安裝」的紀錄（已交給更新程式，或內容不再有效）。
pub(super) fn clear_pending(updates_dir: &Path) {
    let _ = fs::remove_file(pending_path(updates_dir));
}

/// 讀回並重新驗證「已可安裝」：資料夾必須在 `updates` 之內、版本比目前新、內容摘要相符。
fn restore_pending(updates_dir: &Path, current: &Version) -> Option<StagedUpdate> {
    let text = fs::read_to_string(pending_path(updates_dir)).ok()?;
    let pending = PendingInstall::parse(&text);
    let base = std::path::absolute(updates_dir).ok()?;
    let inside = |path: &Path| {
        std::path::absolute(path).is_ok_and(|abs| abs.starts_with(&base) && abs != base)
    };
    // 兩個路徑都先正規化為絕對路徑（解析 `..`）再比對，`root=…\v0.6.0\..\..\..\x` 逃不出 `updates`
    let normalized = |path: &Path| std::path::absolute(path).ok();
    let valid = pending.as_ref().is_some_and(|p| {
        inside(&p.work_dir)
            && inside(&p.root)
            && normalized(&p.root)
                .zip(normalized(&p.work_dir))
                .is_some_and(|(root, work)| root.starts_with(work))
            && is_newer(&p.version, current)
            && read_bundle_version(&p.root).as_ref() == Some(&p.version)
            && staged_tree_digest(&p.root).is_ok_and(|d| d == p.digest)
    });
    match (pending, valid) {
        (Some(p), true) => Some(StagedUpdate {
            version: p.version,
            root: p.root,
            work_dir: p.work_dir,
        }),
        (pending, _) => {
            tracing::info!("已可安裝的更新不再有效，改為重新下載");
            clear_pending(updates_dir);
            if let Some(p) = pending {
                if inside(&p.work_dir) {
                    let _ = fs::remove_dir_all(&p.work_dir);
                }
            }
            None
        }
    }
}

/// 啟動時背景工作的輸入。
pub(super) struct StartupInput {
    pub updates_dir: PathBuf,
    pub staging_dir: PathBuf,
    pub install_dir: Option<PathBuf>,
    pub current: Version,
    pub copy_updater: CopyUpdater,
}

/// 啟動時背景工作的結果。
#[derive(Debug, Default)]
pub(super) struct StartupResult {
    /// 重新開啟後仍可安裝的更新
    pub ready: Option<PreparedHandoff>,
}

/// 啟動時（背景）：讀回「已可安裝」→ 清理殘留。中斷的更新已在讀取設定前由
/// [`recover_before_load`] 處理。
pub(super) fn run_startup(input: &StartupInput) -> StartupResult {
    let mut result = StartupResult { ready: None };
    if let Some(staged) = restore_pending(&input.updates_dir, &input.current) {
        match (input.copy_updater)(&input.updates_dir) {
            Ok(updater_exe) => {
                result.ready = Some(PreparedHandoff {
                    staged,
                    updater_exe,
                });
            }
            Err(err) => tracing::warn!(error = %err, "無法準備更新程式"),
        }
    }
    let keep = result.ready.as_ref().map(|r| r.staged.work_dir.clone());
    cleanup(input, keep.as_deref());
    result
}

/// 主程式啟動時、**讀取版面與設定之前**的復原（只有換版日誌存在時才做事，平常只是一次檔案查詢）：
/// 還原資料快照必須在設定載入之前，否則會和已載入的設定互相覆寫。絕不搬動主程式正在執行的安裝目錄；
/// 主程式就是日誌裡的新版時回傳 [`StartRecovery::FinishWhenReady`]，介面就緒後再呼叫
/// [`finish_after_ready`]。結果寫在結果檔，由 [`super::UpdateService`] 讀取。
#[must_use]
pub fn recover_before_load(updates_dir: &Path, install_dir: Option<&Path>) -> StartRecovery {
    if !journal_exists(updates_dir) {
        return StartRecovery::Nothing;
    }
    let mut retain = |dir: &Path| retain_outside(updates_dir, dir);
    let (outcome, next) = recover_at_start(start_env(updates_dir, install_dir, false, &mut retain));
    tracing::info!(?outcome, ?next, "啟動時檢查中斷的更新");
    next
}

/// 主迴圈開始（介面已就緒）一段時間後：主程式就是日誌裡的新版時完成換版（刪除日誌與資料快照、取消
/// `RunOnce`）。回傳 `true` 表示更新程式或復原正持有鎖，稍後應再試一次。
pub fn finish_after_ready(updates_dir: &Path, install_dir: Option<&Path>) -> bool {
    if !journal_exists(updates_dir) {
        return false;
    }
    let mut retain = |dir: &Path| retain_outside(updates_dir, dir);
    let (outcome, _) = recover_at_start(start_env(updates_dir, install_dir, true, &mut retain));
    tracing::info!(?outcome, "介面就緒後完成換版");
    outcome == apply_update::RecoverOutcome::Busy
}

/// 主程式外的 `--recover` 要從安裝目錄外的複本執行（它可能需要搬動安裝目錄）。複本由
/// [`prepare_recover_exe`] 準備，登錄 `RunOnce` 後清掉其他用不到的更新程式複本。
fn retain_outside(updates_dir: &Path, install_dir: &Path) {
    let prepared = std::env::current_exe().and_then(|source| {
        prepare_recover_exe(
            updates_dir,
            &source,
            apply_update::registered_recovery_exe(),
        )
    });
    match prepared {
        Ok(exe) => {
            apply_update::register_recovery_with(&exe, install_dir);
            prune_updater_copies(updates_dir, exe.parent());
        }
        Err(err) => tracing::warn!(error = %err, "無法準備復原用的執行檔複本"),
    }
}

/// 準備 `--recover` 用的執行檔：
/// - `RunOnce` 已指向 `updates` 裡仍存在、大小與目前執行檔相同的複本（例如更新程式自己的）時沿用；
/// - 固定的 `updates\recover\deskkit-app.exe` 大小相同時沿用；
/// - 否則先複製到暫存檔再改名取代（不會留下複製到一半的執行檔）。取代失敗（例如那個複本正在執行）但
///   檔案存在時仍使用它。
fn prepare_recover_exe(
    updates_dir: &Path,
    source: &Path,
    registered: Option<PathBuf>,
) -> std::io::Result<PathBuf> {
    let size = fs::metadata(source)?.len();
    let same_size = |path: &Path| fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == size);
    if let Some(exe) = registered.filter(|exe| is_update_copy(updates_dir, exe) && same_size(exe)) {
        return Ok(exe);
    }
    let dir = updates_dir.join(RECOVER_DIR_NAME);
    let target = dir.join(APP_EXE_NAME);
    if same_size(&target) {
        return Ok(target);
    }
    fs::create_dir_all(&dir)?;
    let temp = dir.join(format!("{APP_EXE_NAME}.{}.tmp", std::process::id()));
    fs::copy(source, &temp)?;
    match fs::rename(&temp, &target) {
        Ok(()) => Ok(target),
        Err(err) => {
            let _ = fs::remove_file(&temp);
            if target.is_file() {
                Ok(target)
            } else {
                Err(err)
            }
        }
    }
}

/// 執行檔是否就在 `updates\updater-*\` 或 `updates\recover\` 裡（先轉為絕對路徑，`..` 不能繞出去）。
fn is_update_copy(updates_dir: &Path, exe: &Path) -> bool {
    let (Ok(exe), Ok(updates)) = (std::path::absolute(exe), std::path::absolute(updates_dir))
    else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    let named = dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            name.starts_with(UPDATER_DIR_PREFIX) || name.eq_ignore_ascii_case(RECOVER_DIR_NAME)
        });
    named
        && dir
            .parent()
            .is_some_and(|parent| same_path(parent, &updates))
}

/// 清掉 `RunOnce` 用不到的 `updater-*` 複本（保留 `keep` 與這個行程自己的）。
fn prune_updater_copies(updates_dir: &Path, keep: Option<&Path>) {
    let own = updater_dir_name();
    let Ok(entries) = fs::read_dir(updates_dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let kept = keep.is_some_and(|k| same_path(k, &path)) || name == own;
        if name.starts_with(UPDATER_DIR_PREFIX) && !kept && path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

fn start_env<'a>(
    updates_dir: &Path,
    install_dir: Option<&Path>,
    ui_ready: bool,
    retain: &'a mut dyn FnMut(&Path),
) -> StartEnv<'a> {
    StartEnv {
        updates_dir: updates_dir.to_path_buf(),
        data_dir: updates_dir
            .parent()
            .map_or_else(|| updates_dir.to_path_buf(), Path::to_path_buf),
        lock_name: UPDATER_MUTEX_NAME.to_string(),
        trusted: apply_update::trusted_install_dirs(install_dir),
        running_dir: install_dir.map(Path::to_path_buf),
        running_version: deskkit_common::host_version().to_string(),
        ui_ready,
        retain,
        settle: apply_update::settle_registration,
    }
}

/// 清掉上一次留下的更新程式複本、解開的新版、資料快照、`.dkwidget` 暫存與失敗的新版。
/// 換版進行中（有日誌）或更新程式在執行時（取不到鎖）不清。
fn cleanup(input: &StartupInput, keep: Option<&Path>) {
    let Some(_lock) = apply_update::claim_lock(UPDATER_MUTEX_NAME) else {
        return;
    };
    if journal_exists(&input.updates_dir) {
        return;
    }
    let own_updater = updater_dir_name();
    if let Ok(entries) = fs::read_dir(&input.updates_dir) {
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let stale = (name.starts_with(UPDATER_DIR_PREFIX) && name != own_updater)
                || name == RECOVER_DIR_NAME
                || (name.starts_with('v') && keep.is_none_or(|k| !same_path(k, &path)))
                || name.starts_with(apply_update::SNAPSHOT_DIR_PREFIX);
            if stale && path.is_dir() {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
    let _ = fs::remove_file(input.updates_dir.join(apply_update::READY_FILE_NAME));
    sweep_stale_staging(&input.staging_dir);
    // 還原舊版時另存的 `*.pre-rollback`（可能含使用者的設定）保留 30 天
    if let Some(data_dir) = input.updates_dir.parent() {
        let removed = apply_update::sweep_leftovers(data_dir, apply_update::LEFTOVER_MAX_AGE);
        if removed > 0 {
            tracing::info!(removed, "已清掉超過 30 天的還原前副本");
        }
    }
    if let Some(install) = &input.install_dir {
        apply_update::sweep_failed_builds(install);
    }
}

/// `staging\pkg-*`：審閱中當機或被結束而留下的 `.dkwidget` 暫存。
fn sweep_stale_staging(staging_dir: &Path) {
    let Ok(entries) = fs::read_dir(staging_dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age >= STALE_STAGING_AGE);
        if name.starts_with("pkg-") && old && entry.path().is_dir() {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "deskkit-startup-{tag}-{}-{:x}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn staged(updates: &Path, version: &str) -> StagedUpdate {
        let work_dir = updates.join(format!("v{version}"));
        let root = work_dir.join("extract").join("DeskKit");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(APP_EXE_NAME), b"MZ").unwrap();
        fs::write(root.join("VERSION"), version).unwrap();
        StagedUpdate {
            version: Version::parse(version).unwrap(),
            root,
            work_dir,
        }
    }

    #[test]
    fn a_ready_update_survives_a_restart_only_while_its_content_is_unchanged() {
        let root = temp_root("pending");
        let updates = root.join("updates");
        let current = Version::new(0, 5, 0);
        let update = staged(&updates, "0.6.0");
        save_pending(&updates, &update).unwrap();
        assert_eq!(restore_pending(&updates, &current), Some(update.clone()));
        // 內容被改過：不使用，並刪除
        fs::write(update.root.join(APP_EXE_NAME), b"tampered").unwrap();
        assert_eq!(restore_pending(&updates, &current), None);
        assert!(!update.work_dir.exists());
        assert!(!pending_path(&updates).exists());
        // 已經是這個版本（更新完成）：不再提供
        let update = staged(&updates, "0.6.0");
        save_pending(&updates, &update).unwrap();
        assert_eq!(restore_pending(&updates, &Version::new(0, 6, 0)), None);
        // 指到 `updates` 以外的紀錄一律不採用
        let outside = staged(&root.join("elsewhere"), "0.6.0");
        save_pending(&updates, &outside).unwrap();
        assert_eq!(restore_pending(&updates, &current), None);
        assert!(outside.root.exists(), "never deletes outside updates");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn startup_cleanup_keeps_the_ready_update_and_fresh_staging() {
        let root = temp_root("cleanup");
        let updates = root.join("updates");
        let staging = root.join("staging");
        let keep = staged(&updates, "0.6.0");
        let stale = staged(&updates, "0.5.9");
        fs::create_dir_all(updates.join("updater-1")).unwrap();
        fs::create_dir_all(staging.join("pkg-fresh")).unwrap();
        let input = StartupInput {
            updates_dir: updates.clone(),
            staging_dir: staging.clone(),
            install_dir: None,
            current: Version::new(0, 5, 0),
            copy_updater,
        };
        cleanup(&input, Some(&keep.work_dir));
        assert!(keep.root.exists());
        assert!(!stale.work_dir.exists());
        assert!(!updates.join("updater-1").exists());
        assert!(staging.join("pkg-fresh").exists(), "recent staging is kept");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn unused_updater_copies_are_pruned_but_the_registered_one_is_kept() {
        let root = temp_root("prune");
        let updates = root.join("updates");
        for name in ["updater-1", "updater-2", RECOVER_DIR_NAME, "v0.6.0"] {
            fs::create_dir_all(updates.join(name)).unwrap();
        }
        prune_updater_copies(&updates, Some(&updates.join("updater-2")));
        assert!(!updates.join("updater-1").exists());
        assert!(updates.join("updater-2").exists(), "RunOnce points here");
        assert!(updates.join(RECOVER_DIR_NAME).exists());
        assert!(updates.join("v0.6.0").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn the_recover_exe_is_copied_once_atomically_and_reused_when_it_matches() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = temp_root("recover-exe");
        let updates = root.join("updates");
        fs::create_dir_all(&updates).unwrap();
        let source = root.join("source.exe");
        fs::write(&source, b"build-1").unwrap();
        let target = updates.join(RECOVER_DIR_NAME).join(APP_EXE_NAME);
        // 第一次：複製到固定位置，不留下暫存檔
        assert_eq!(
            prepare_recover_exe(&updates, &source, None).unwrap(),
            target
        );
        assert_eq!(fs::read(&target).unwrap(), b"build-1");
        assert_eq!(
            fs::read_dir(updates.join(RECOVER_DIR_NAME))
                .unwrap()
                .count(),
            1
        );
        // 大小相同：沿用，不再複製
        fs::write(&target, b"build-X").unwrap();
        assert_eq!(
            prepare_recover_exe(&updates, &source, None).unwrap(),
            target
        );
        assert_eq!(fs::read(&target).unwrap(), b"build-X");
        // `RunOnce` 指向更新程式的複本：大小相同才沿用
        let helper_copy = updates.join("updater-7").join(APP_EXE_NAME);
        fs::create_dir_all(helper_copy.parent().unwrap()).unwrap();
        fs::write(&helper_copy, b"build-2").unwrap();
        assert_eq!(
            prepare_recover_exe(&updates, &source, Some(helper_copy.clone())).unwrap(),
            helper_copy
        );
        fs::write(&helper_copy, b"older").unwrap();
        assert_eq!(
            prepare_recover_exe(&updates, &source, Some(helper_copy)).unwrap(),
            target
        );
        // `updates` 外的登錄不沿用
        assert_eq!(
            prepare_recover_exe(&updates, &source, Some(source.clone())).unwrap(),
            target
        );
        // 只認 `updates\updater-*\` 與 `updates\recover\`；`..` 繞出去或其他資料夾都不算
        assert!(is_update_copy(
            &updates,
            &updates.join("updater-7").join(APP_EXE_NAME)
        ));
        assert!(is_update_copy(&updates, &target));
        assert!(!is_update_copy(
            &updates,
            &updates.join("v0.6.0").join(APP_EXE_NAME)
        ));
        assert!(!is_update_copy(&updates, &updates.join(APP_EXE_NAME)));
        assert!(!is_update_copy(
            &updates,
            &updates
                .join("updater-7")
                .join("..")
                .join("..")
                .join("updater-8")
                .join(APP_EXE_NAME)
        ));
        // 大小不同：取代；取代失敗（複本正在使用）但檔案存在時仍使用它
        fs::write(&source, b"build-two").unwrap();
        {
            let _busy = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&target)
                .unwrap();
            assert_eq!(
                prepare_recover_exe(&updates, &source, None).unwrap(),
                target
            );
        }
        assert_eq!(fs::read(&target).unwrap(), b"build-X");
        assert_eq!(
            fs::read_dir(updates.join(RECOVER_DIR_NAME))
                .unwrap()
                .count(),
            1
        );
        assert_eq!(
            prepare_recover_exe(&updates, &source, None).unwrap(),
            target
        );
        assert_eq!(fs::read(&target).unwrap(), b"build-two");
        let _ = fs::remove_dir_all(root);
    }
}
