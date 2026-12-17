//! 依換版日誌復原中斷的更新（`--recover`，以及主程式啟動時在背景執行）。
//!
//! - 整個復原期間持有更新程式互斥鎖：`RunOnce` 的 `--recover` 與開機自動啟動的主程式不會同時動手；
//!   取不到鎖（更新程式或另一個復原正在執行）就什麼都不做。
//! - 日誌裡的安裝目錄必須是**受信任的**位置（登錄的 `InstallLocation`、`RunOnce` 命令列帶的安裝目錄，
//!   或主程式自己的安裝目錄）；不符的日誌不採取任何動作，也不會從那裡重新啟動任何程式。
//! - 只有清理完成或成功還原時才刪除日誌；無法還原時保留日誌並重新登錄 `RunOnce`，下次登入再試。

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use deskkit_common::semver::Version;

use super::snapshot;
use super::{
    APP_EXE_NAME, ApplyKind, ApplyReason, ApplyRecord, LaunchCheck, RetryPolicy, SnapshotState,
    SwapJournal, SwapPhase, backup_dir_for, claim_lock, is_complete_install, is_installed_copy,
    is_owned_dir, journal_path, read_install_version, read_journal, remove_journal, roll_back,
    same_path, write_result,
};

/// 中斷的更新要怎麼處理（純函式 [`decide_recovery`] 的結果）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    /// 沒有日誌：不用做任何事
    Nothing,
    /// 安裝目錄是更新前的版本（還沒改名或已還原）：還原資料快照並清掉日誌
    Cleanup,
    /// 新版已完整放入：確認它能就緒，否則還原
    VerifyNew,
    /// 安裝目錄不見或不完整、備份完整：還原備份
    RestoreBackup,
    /// 兩者都不完整：無法自動還原
    Unrecoverable,
}

/// 決定復原動作需要的資料夾狀態。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveryFacts {
    /// 安裝目錄完整（主程式、`VERSION` 與完成標記都在）
    pub install_complete: bool,
    /// 安裝目錄有主程式與 `VERSION`（沒有完成標記也可能是使用者以舊版安裝腳本重新安裝的）
    pub install_runnable: bool,
    /// 安裝目錄的版本
    pub install_version: Option<String>,
    /// 備份完整（主程式與 `VERSION` 都在；備份是改名而來，不會只有一半）
    pub backup_complete: bool,
}

/// 依日誌與資料夾狀態決定復原動作。
#[must_use]
pub fn decide_recovery(journal: Option<&SwapJournal>, facts: &RecoveryFacts) -> RecoveryAction {
    let Some(journal) = journal else {
        return RecoveryAction::Nothing;
    };
    let version = facts.install_version.as_deref();
    // 沒有完成標記、但可以執行且不是這次換版的新版：不是中斷的複製（那一定是目標版本），而是使用者
    // 自己重新安裝的版本——絕不把它移到 `.failed-*`
    let reinstalled = facts.install_runnable && version != Some(journal.to.as_str());
    if facts.install_complete || reinstalled {
        return if journal.phase != SwapPhase::Started && version == Some(journal.to.as_str()) {
            RecoveryAction::VerifyNew
        } else {
            // 還是更新前的版本（或使用者自己重新安裝了別的版本）：不動安裝目錄
            RecoveryAction::Cleanup
        };
    }
    if facts.backup_complete {
        RecoveryAction::RestoreBackup
    } else {
        RecoveryAction::Unrecoverable
    }
}

/// 復原的環境（測試注入）。
pub struct RecoverEnv<'a, 'b> {
    /// `updates` 資料夾
    pub updates_dir: PathBuf,
    /// 使用者資料夾（資料快照還原到這裡）
    pub data_dir: PathBuf,
    /// 改名重試
    pub policy: RetryPolicy,
    /// 互斥鎖名稱（正式為 [`super::UPDATER_MUTEX_NAME`]）
    pub lock_name: String,
    /// 受信任的安裝目錄
    pub trusted: Vec<PathBuf>,
    /// 確認新版能就緒；`None` 表示這裡不能確認（保留日誌給下次登入的 `--recover`）
    pub verify: Option<&'a mut dyn FnMut(&Path) -> LaunchCheck>,
    /// 重新啟動還原後的版本（只在主程式存在時呼叫）
    pub relaunch: &'b mut dyn FnMut(&Path),
    /// 保留日誌時呼叫（正式為重新登錄 `RunOnce`）
    pub retain: &'b mut dyn FnMut(&Path),
    /// 換版完成（日誌已刪除）時在鎖內呼叫，參數是安裝目錄（正式為 [`super::settle_registration`]：取消
    /// `RunOnce`、更新「已安裝的應用程式」的版本號）
    pub settle: fn(&Path),
    /// 呼叫端就是從日誌的安裝目錄執行的主程式：絕不改名或回滾那個資料夾（交給 `RunOnce` 的
    /// `--recover` 在主程式外處理），只做不搬動安裝目錄的清理
    pub in_place: bool,
    /// 主程式的單一實例互斥鎖名稱（`--recover` 用）：DeskKit 正在執行時不啟動、不搬動任何東西，
    /// 保留日誌（由執行中的主程式在介面就緒後完成，或下次登入再試）。主程式自己呼叫時為 `None`
    pub app_lock_name: Option<String>,
}

/// 復原的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoverOutcome {
    /// 沒有日誌
    NoJournal,
    /// 更新程式或另一個復原正在執行（什麼都沒做）
    Busy,
    /// 日誌的安裝目錄不受信任（日誌已刪除，什麼都沒做）
    Untrusted,
    /// 新版需要確認但這裡不能確認（日誌保留）
    Deferred,
    /// 已處理；有結果時已寫入結果檔
    Done(Option<ApplyRecord>),
}

fn facts_for(install: &Path) -> RecoveryFacts {
    RecoveryFacts {
        install_complete: is_complete_install(install),
        install_runnable: is_installed_copy(install),
        install_version: read_install_version(install),
        backup_complete: is_installed_copy(&backup_dir_for(install)),
    }
}

/// 依日誌復原中斷的更新。
pub fn recover(env: &mut RecoverEnv<'_, '_>) -> RecoverOutcome {
    let Some(_lock) = claim_lock(&env.lock_name) else {
        return RecoverOutcome::Busy;
    };
    let Some(journal) = read_journal(&env.updates_dir) else {
        // 格式不符的日誌也清掉
        remove_journal(&env.updates_dir);
        return RecoverOutcome::NoJournal;
    };
    let install = journal.install_dir.clone();
    if !env.trusted.iter().any(|t| same_path(t, &install)) {
        tracing::error!(install = %install.display(), "換版日誌的安裝目錄不受信任，不採取任何動作");
        remove_journal(&env.updates_dir);
        return RecoverOutcome::Untrusted;
    }
    // 任何啟動或搬動之前：DeskKit 已在執行（使用者或開機自動啟動開了它）就不動手
    if env
        .app_lock_name
        .as_deref()
        .is_some_and(deskkit_desktop::instance_exists)
    {
        tracing::info!("DeskKit 正在執行，這次不復原，保留換版日誌");
        (env.retain)(&install);
        return RecoverOutcome::Deferred;
    }
    let action = decide_recovery(Some(&journal), &facts_for(&install));
    tracing::info!(?action, phase = ?journal.phase, install = %install.display(), in_place = env.in_place, "復原中斷的更新");
    if env.in_place && action == RecoveryAction::RestoreBackup {
        // 回滾會搬動正在執行的資料夾：保留日誌給主程式外的 `--recover`
        (env.retain)(&install);
        return RecoverOutcome::Deferred;
    }
    let from = Version::parse(&journal.from).unwrap_or_else(|_| Version::new(0, 0, 0));
    let to = Version::parse(&journal.to).unwrap_or_else(|_| Version::new(0, 0, 0));
    let record = |kind, reason| ApplyRecord::new(kind, &from, &to, reason);
    let outcome = match action {
        RecoveryAction::Nothing => return RecoverOutcome::NoJournal,
        RecoveryAction::Cleanup => {
            // 換版開始後、安裝目錄是更新前的版本：更新程式已還原舊版但沒來得及清日誌，資料可能已被
            // 新版改寫，還原快照。還沒開始改名（started）或安裝目錄是其他版本（使用者重新安裝）時，
            // 新版沒有執行過或資料屬於使用者的新安裝，不還原
            let old_build_back = journal.phase != SwapPhase::Started
                && read_install_version(&install).as_deref() == Some(journal.from.as_str());
            if old_build_back {
                // 新版寫下的暫定結果（「已更新到」）不再成立：改寫為已還原
                let snapshot = restore_snapshot(env, &journal);
                let rolled_back = record(ApplyKind::RolledBack, Some(ApplyReason::Interrupted))
                    .with_snapshot(snapshot);
                finish(env, &install, Some(rolled_back))
            } else {
                snapshot::discard(&env.updates_dir);
                finish(env, &install, None)
            }
        }
        RecoveryAction::VerifyNew => {
            let Some(verify) = env.verify.as_mut() else {
                // 這裡不能確認新版：保留日誌（與其他延後的情況一樣登錄 `RunOnce`）
                (env.retain)(&install);
                return RecoverOutcome::Deferred;
            };
            match verify(&install.join(APP_EXE_NAME)) {
                check if env.in_place && check != LaunchCheck::Healthy => {
                    (env.retain)(&install);
                    return RecoverOutcome::Deferred;
                }
                LaunchCheck::Healthy => {
                    snapshot::discard(&env.updates_dir);
                    finish(env, &install, None)
                }
                LaunchCheck::NotReady => {
                    restore_or_keep(env, &journal, record, ApplyReason::NotReady)
                }
                LaunchCheck::Failed(detail) => {
                    tracing::warn!(%detail, "復原：新版無法正常啟動");
                    restore_or_keep(env, &journal, record, ApplyReason::LaunchFailed)
                }
            }
        }
        RecoveryAction::RestoreBackup => {
            // 不完整的安裝目錄只在屬於 DeskKit（或是空的）時移開
            if !install.exists() || is_owned_dir(&install) || dir_is_empty(&install) {
                restore_or_keep(env, &journal, record, ApplyReason::Interrupted)
            } else {
                keep(
                    env,
                    &install,
                    record(ApplyKind::Failed, Some(ApplyReason::ForeignFolder)),
                )
            }
        }
        RecoveryAction::Unrecoverable => keep(
            env,
            &install,
            record(ApplyKind::Failed, Some(ApplyReason::RestoreFailed)),
        ),
    };
    if let RecoverOutcome::Done(Some(_)) = &outcome {
        if is_complete_install(&install) {
            (env.relaunch)(&install);
        }
    }
    outcome
}

/// 還原備份與資料快照；成功時刪除日誌，失敗時保留日誌。
fn restore_or_keep(
    env: &mut RecoverEnv<'_, '_>,
    journal: &SwapJournal,
    record: impl Fn(ApplyKind, Option<ApplyReason>) -> ApplyRecord,
    reason: ApplyReason,
) -> RecoverOutcome {
    let install = journal.install_dir.as_path();
    match roll_back(install, env.policy) {
        Ok(()) => {
            let snapshot = restore_snapshot(env, journal);
            finish(
                env,
                install,
                Some(record(ApplyKind::RolledBack, Some(reason)).with_snapshot(snapshot)),
            )
        }
        Err(detail) => keep(
            env,
            install,
            record(ApplyKind::Failed, Some(ApplyReason::RestoreFailed)).with_detail(detail),
        ),
    }
}

/// 只還原屬於這次換版（日誌）的快照；別次換版留下的快照直接丟棄，不蓋掉之後的資料。回傳快照狀態
/// （沒有這次換版的快照時為 `Skipped`：換版時資料超過上限）。
fn restore_snapshot(env: &RecoverEnv<'_, '_>, journal: &SwapJournal) -> SnapshotState {
    let binding = journal.snapshot_binding();
    let mut state = SnapshotState::Skipped;
    if snapshot::exists(&env.updates_dir) && snapshot::belongs_to(&env.updates_dir, &binding) {
        state = match snapshot::restore(&env.data_dir, &env.updates_dir, &binding) {
            Ok(()) => SnapshotState::Taken,
            Err(err) => {
                tracing::warn!(error = %err, "無法還原更新前的資料快照");
                SnapshotState::RestoreFailed
            }
        };
    } else if snapshot::exists(&env.updates_dir) {
        tracing::warn!("資料快照不屬於這次換版，不還原");
    }
    snapshot::discard(&env.updates_dir);
    state
}

/// 完成：刪除日誌，寫入結果。
/// 換版處理完畢：刪除日誌、寫入結果，並在鎖內取消 `RunOnce`、更新「已安裝的應用程式」的版本號。
fn finish(env: &RecoverEnv<'_, '_>, install: &Path, record: Option<ApplyRecord>) -> RecoverOutcome {
    remove_journal(&env.updates_dir);
    (env.settle)(install);
    if let Some(record) = &record {
        write_result(&env.updates_dir, record);
    }
    RecoverOutcome::Done(record)
}

/// 無法處理：保留日誌與快照，重新登錄下次登入時再試，寫入結果。
fn keep(env: &mut RecoverEnv<'_, '_>, install: &Path, record: ApplyRecord) -> RecoverOutcome {
    tracing::error!(detail = %record.detail, "無法還原中斷的更新，保留日誌待下次再試");
    (env.retain)(install);
    write_result(&env.updates_dir, &record);
    RecoverOutcome::Done(Some(record))
}

fn dir_is_empty(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|mut it| it.next().is_none())
}

/// 主程式啟動時所有改名加起來的重試上限（約 1 秒；搬不動就交給 `--recover`）。
pub const STARTUP_RETRY_BUDGET: std::time::Duration = std::time::Duration::from_secs(1);

/// 主程式啟動時的復原接下來要做什麼。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartRecovery {
    /// 沒有要做的
    Nothing,
    /// 主程式就是日誌裡的新版：等介面就緒後（[`recover_at_start`] 帶 `ui_ready`）再完成換版
    FinishWhenReady,
}

/// 主程式啟動時的復原環境。
pub struct StartEnv<'a> {
    /// `updates` 資料夾
    pub updates_dir: PathBuf,
    /// 使用者資料夾
    pub data_dir: PathBuf,
    /// 互斥鎖名稱
    pub lock_name: String,
    /// 受信任的安裝目錄
    pub trusted: Vec<PathBuf>,
    /// 主程式執行所在的安裝目錄（開發版為 `None`）
    pub running_dir: Option<PathBuf>,
    /// 主程式的版本
    pub running_version: String,
    /// 介面已就緒（主迴圈開始）：可以確認「主程式就是新版」並完成換版
    pub ui_ready: bool,
    /// 保留日誌時呼叫（正式為以安裝目錄外的複本登錄 `RunOnce`）
    pub retain: &'a mut dyn FnMut(&Path),
    /// 換版完成時在鎖內呼叫（見 [`RecoverEnv::settle`]）
    pub settle: fn(&Path),
}

/// 主程式啟動時的復原：讀取設定之前（`ui_ready = false`）與主迴圈開始後（`ui_ready = true`）各呼叫一次。
///
/// - 日誌的安裝目錄就是主程式執行所在的資料夾時，**絕不改名或回滾它**：主程式就是新版時等介面就緒才
///   完成換版（刪除日誌與快照），其他需要搬動資料夾的情況保留日誌給主程式外的 `--recover`。
/// - 不搬動安裝目錄的清理（例如還原舊版後沒來得及清的日誌、還原資料快照）照常在讀取設定前完成。
/// - 所有改名的重試加起來最多約 1 秒。
pub fn recover_at_start(env: StartEnv<'_>) -> (RecoverOutcome, StartRecovery) {
    let journal = read_journal(&env.updates_dir);
    let in_place = journal.as_ref().is_some_and(|j| {
        env.running_dir
            .as_deref()
            .is_some_and(|dir| same_path(dir, &j.install_dir))
    });
    // 主程式就是日誌裡的新版，而且安裝目錄是完整的新版（只差確認就緒）
    let running_new = in_place
        && journal.as_ref().is_some_and(|j| {
            j.to == env.running_version
                && decide_recovery(Some(j), &facts_for(&j.install_dir)) == RecoveryAction::VerifyNew
        });
    let mut healthy = |_: &Path| LaunchCheck::Healthy;
    let verify: Option<&mut dyn FnMut(&Path) -> LaunchCheck> = if env.ui_ready && running_new {
        Some(&mut healthy)
    } else {
        None
    };
    let outcome = recover(&mut RecoverEnv {
        updates_dir: env.updates_dir,
        data_dir: env.data_dir,
        policy: RetryPolicy::within(STARTUP_RETRY_BUDGET),
        lock_name: env.lock_name,
        trusted: env.trusted,
        verify,
        // 主程式自己就在執行，不另外啟動
        relaunch: &mut |_| {},
        retain: env.retain,
        settle: env.settle,
        in_place,
        // 主程式自己持有單一實例鎖
        app_lock_name: None,
    });
    // 更新程式或復原正持有鎖（例如更新程式剛被結束、鎖還沒放開）時也排定：介面就緒後再試
    let next = if matches!(outcome, RecoverOutcome::Deferred | RecoverOutcome::Busy)
        && running_new
        && !env.ui_ready
    {
        StartRecovery::FinishWhenReady
    } else {
        StartRecovery::Nothing
    };
    (outcome, next)
}

/// 日誌是否存在（不讀內容）。
#[must_use]
pub fn journal_exists(updates_dir: &Path) -> bool {
    journal_path(updates_dir).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply_update::test_support::{FAST, make_build, temp_root};
    use crate::apply_update::{
        COMPLETE_MARKER, OWNER_MARKER, VERSION_FILE_NAME, absolute, fill_build, take_last_result,
        write_journal,
    };
    use std::sync::atomic::{AtomicU32, Ordering};

    static LOCK_SEQ: AtomicU32 = AtomicU32::new(0);

    /// 每個測試用自己的互斥鎖名稱（同一行程內並行的測試互不影響）。
    fn lock_name() -> String {
        format!(
            "Local\\DeskKit.Test.Recover.{}.{}",
            std::process::id(),
            LOCK_SEQ.fetch_add(1, Ordering::Relaxed)
        )
    }

    struct Case {
        root: PathBuf,
        install: PathBuf,
        updates: PathBuf,
        data: PathBuf,
    }

    impl Drop for Case {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    /// 安裝目錄 0.5.0（完整）、資料夾一份版面，並寫好日誌。
    fn case(tag: &str, phase: SwapPhase) -> Case {
        let root = temp_root(tag);
        let install = root.join("Programs").join("DeskKit");
        let data = root.join("data");
        let updates = data.join("updates");
        make_build(&install, "0.5.0", "old");
        fs::write(install.join(COMPLETE_MARKER), "ok").unwrap();
        fs::write(install.join(OWNER_MARKER), "ok").unwrap();
        fs::create_dir_all(&updates).unwrap();
        fs::write(data.join("layout.json"), "v3").unwrap();
        write_journal(
            &updates,
            &SwapJournal {
                id: "swap-1".to_string(),
                phase,
                install_dir: absolute(&install),
                from: "0.5.0".to_string(),
                to: "0.6.0".to_string(),
            },
        )
        .unwrap();
        Case {
            root,
            install,
            updates,
            data,
        }
    }

    /// 以預設的假環境執行復原；回傳結果、重新啟動次數與保留次數。
    fn run(
        c: &Case,
        lock: &str,
        verify: Option<&mut dyn FnMut(&Path) -> LaunchCheck>,
    ) -> (RecoverOutcome, u32, u32) {
        let mut relaunched = 0;
        let mut retained = 0;
        let outcome = recover(&mut RecoverEnv {
            updates_dir: c.updates.clone(),
            data_dir: c.data.clone(),
            policy: FAST,
            lock_name: lock.to_string(),
            trusted: vec![absolute(&c.install)],
            verify,
            relaunch: &mut |_| relaunched += 1,
            retain: &mut |_| retained += 1,
            settle: |_| {},
            in_place: false,
            app_lock_name: None,
        });
        (outcome, relaunched, retained)
    }

    fn binding(c: &Case) -> snapshot::SnapshotBinding {
        read_journal(&c.updates).map_or_else(
            || unreachable!("case writes a journal"),
            |j| j.snapshot_binding(),
        )
    }

    fn back_up(c: &Case) {
        fs::rename(&c.install, backup_dir_for(&c.install)).unwrap();
    }

    fn done_kind(outcome: &RecoverOutcome) -> Option<ApplyKind> {
        match outcome {
            RecoverOutcome::Done(Some(r)) => Some(r.kind),
            _ => None,
        }
    }

    #[test]
    fn recovery_decision_covers_every_journal_state() {
        let journal = |phase| SwapJournal {
            id: "swap-1".to_string(),
            phase,
            install_dir: PathBuf::from(r"C:\Programs\DeskKit"),
            from: "0.5.0".to_string(),
            to: "0.6.0".to_string(),
        };
        let facts = |install_complete, version: Option<&str>, backup_complete| RecoveryFacts {
            install_complete,
            install_runnable: install_complete,
            install_version: version.map(str::to_string),
            backup_complete,
        };
        let old = facts(true, Some("0.5.0"), false);
        let new = facts(true, Some("0.6.0"), true);
        assert_eq!(decide_recovery(None, &old), RecoveryAction::Nothing);
        for phase in [SwapPhase::Started, SwapPhase::BackedUp, SwapPhase::Swapped] {
            assert_eq!(
                decide_recovery(Some(&journal(phase)), &old),
                RecoveryAction::Cleanup
            );
            assert_eq!(
                decide_recovery(Some(&journal(phase)), &facts(false, None, true)),
                RecoveryAction::RestoreBackup
            );
            assert_eq!(
                decide_recovery(Some(&journal(phase)), &facts(false, Some("0.6.0"), false)),
                RecoveryAction::Unrecoverable
            );
            let j = journal(phase);
            assert_eq!(SwapJournal::parse(&j.to_text()), Some(j));
        }
        assert_eq!(
            decide_recovery(Some(&journal(SwapPhase::Swapped)), &new),
            RecoveryAction::VerifyNew
        );
        assert_eq!(
            decide_recovery(Some(&journal(SwapPhase::BackedUp)), &new),
            RecoveryAction::VerifyNew,
            "moved in but the journal was not advanced yet"
        );
        assert!(SwapJournal::parse("phase=started\ninstall_dir=relative\\path\n").is_none());
        assert!(SwapJournal::parse("garbage").is_none());
    }

    #[test]
    fn power_loss_between_renames_restores_the_backup_and_the_data_snapshot() {
        let c = case("power", SwapPhase::BackedUp);
        snapshot::take(&c.data, &c.updates, &binding(&c)).unwrap();
        fs::write(c.data.join("layout.json"), "v4-migrated").unwrap();
        back_up(&c);
        let (outcome, relaunched, retained) = run(&c, &lock_name(), None);
        assert_eq!(
            done_kind(&outcome),
            Some(ApplyKind::RolledBack),
            "{outcome:?}"
        );
        assert_eq!((relaunched, retained), (1, 0));
        assert_eq!(
            fs::read_to_string(c.install.join(APP_EXE_NAME)).unwrap(),
            "old"
        );
        assert_eq!(
            fs::read_to_string(c.data.join("layout.json")).unwrap(),
            "v3"
        );
        assert!(!journal_exists(&c.updates));
        assert!(!snapshot::exists(&c.updates));
        assert_eq!(
            take_last_result(&c.updates).and_then(|r| r.reason),
            Some(ApplyReason::Interrupted)
        );
    }

    #[test]
    fn a_genuinely_interrupted_cross_drive_copy_is_detected_and_rolled_back() {
        let c = case("partial", SwapPhase::BackedUp);
        back_up(&c);
        let staged = c.root.join("staged");
        make_build(&staged, "0.6.0", "new");
        fs::write(staged.join("zz-last.bin"), "last").unwrap();
        // 跨磁碟複製：主程式與 VERSION 都已複製，最後一個檔案之前斷電（沒有任何清理）
        fs::create_dir(&c.install).unwrap();
        let copied = fill_build(&staged, &c.install, &mut |file: &Path| {
            if file.file_name().is_some_and(|n| n == "zz-last.bin") {
                Err(std::io::Error::other("power lost"))
            } else {
                Ok(())
            }
        });
        assert!(copied.is_err());
        assert!(c.install.join(APP_EXE_NAME).is_file());
        assert!(c.install.join(VERSION_FILE_NAME).is_file());
        assert!(
            c.install.join(OWNER_MARKER).is_file(),
            "marker written right after create_dir"
        );
        assert!(!is_complete_install(&c.install), "no completion sentinel");
        let (outcome, _, _) = run(&c, &lock_name(), None);
        assert_eq!(
            done_kind(&outcome),
            Some(ApplyKind::RolledBack),
            "{outcome:?}"
        );
        assert_eq!(
            fs::read_to_string(c.install.join(APP_EXE_NAME)).unwrap(),
            "old"
        );
    }

    #[test]
    fn a_failed_restore_keeps_the_journal_and_registers_again() {
        let c = case("keep", SwapPhase::BackedUp);
        // 安裝目錄與備份都不完整
        fs::remove_file(c.install.join(VERSION_FILE_NAME)).unwrap();
        back_up(&c);
        let (outcome, relaunched, retained) = run(&c, &lock_name(), None);
        assert_eq!(done_kind(&outcome), Some(ApplyKind::Failed));
        assert_eq!(
            (relaunched, retained),
            (0, 1),
            "never relaunches a missing build"
        );
        assert!(
            journal_exists(&c.updates),
            "journal kept for the next login"
        );
    }

    #[test]
    fn swapped_phase_runs_one_ready_check_and_rolls_back_when_not_ready() {
        // 新版已放入；登入時確認不能就緒 → 還原
        let c = case("verify", SwapPhase::Swapped);
        back_up(&c);
        let staged = c.root.join("staged");
        make_build(&staged, "0.6.0", "new");
        fs::create_dir(&c.install).unwrap();
        fill_build(&staged, &c.install, &mut |_: &Path| Ok(())).unwrap();
        let mut checks = 0;
        let mut verify = |_: &Path| {
            checks += 1;
            LaunchCheck::NotReady
        };
        let (outcome, relaunched, _) = run(&c, &lock_name(), Some(&mut verify));
        assert_eq!(checks, 1);
        assert_eq!(done_kind(&outcome), Some(ApplyKind::RolledBack));
        assert_eq!(relaunched, 1);
        assert_eq!(
            fs::read_to_string(c.install.join(APP_EXE_NAME)).unwrap(),
            "old"
        );

        // 能就緒：只清掉日誌，保留新版
        let c = case("verify-ok", SwapPhase::Swapped);
        back_up(&c);
        fs::create_dir(&c.install).unwrap();
        fill_build(&staged, &c.install, &mut |_: &Path| Ok(())).unwrap();
        let mut healthy = |_: &Path| LaunchCheck::Healthy;
        let (outcome, relaunched, _) = run(&c, &lock_name(), Some(&mut healthy));
        assert_eq!(outcome, RecoverOutcome::Done(None));
        assert_eq!(relaunched, 0, "the verified build is already running");
        assert_eq!(
            fs::read_to_string(c.install.join(APP_EXE_NAME)).unwrap(),
            "new"
        );
        assert!(!journal_exists(&c.updates));

        // 這裡不能確認（主程式不是從安裝目錄執行）：保留日誌
        let c = case("verify-deferred", SwapPhase::Swapped);
        back_up(&c);
        fs::create_dir(&c.install).unwrap();
        fill_build(&staged, &c.install, &mut |_: &Path| Ok(())).unwrap();
        assert_eq!(run(&c, &lock_name(), None).0, RecoverOutcome::Deferred);
        assert!(journal_exists(&c.updates));
    }

    #[test]
    fn untrusted_journal_paths_are_never_touched_or_launched() {
        let c = case("forged", SwapPhase::BackedUp);
        back_up(&c);
        let mut relaunched = 0;
        let outcome = recover(&mut RecoverEnv {
            updates_dir: c.updates.clone(),
            data_dir: c.data.clone(),
            policy: FAST,
            lock_name: lock_name(),
            trusted: vec![PathBuf::from(r"C:\Somewhere\Else")],
            verify: None,
            relaunch: &mut |_| relaunched += 1,
            retain: &mut |_| {},
            settle: |_| {},
            in_place: false,
            app_lock_name: None,
        });
        assert_eq!(outcome, RecoverOutcome::Untrusted);
        assert_eq!(relaunched, 0);
        assert!(!c.install.exists(), "nothing renamed");
        assert!(backup_dir_for(&c.install).join(APP_EXE_NAME).is_file());
    }

    #[test]
    fn recovery_waits_for_the_lock_and_concurrent_runs_act_once() {
        let c = case("busy", SwapPhase::BackedUp);
        back_up(&c);
        let name = lock_name();
        // 更新程式（或另一個復原）持有鎖：什麼都不做
        let held = claim_lock(&name).unwrap();
        assert_eq!(run(&c, &name, None).0, RecoverOutcome::Busy);
        assert!(journal_exists(&c.updates));
        drop(held);
        // 兩個同時執行：只有一個還原，另一個不是忙碌就是沒有日誌
        let outcomes: Vec<RecoverOutcome> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..2)
                .map(|_| scope.spawn(|| run(&c, &name, None).0))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let restored = outcomes
            .iter()
            .filter(|o| done_kind(o) == Some(ApplyKind::RolledBack))
            .count();
        assert_eq!(restored, 1, "{outcomes:?}");
        assert!(outcomes.iter().all(|o| matches!(
            o,
            RecoverOutcome::Done(_) | RecoverOutcome::Busy | RecoverOutcome::NoJournal
        )));
        assert_eq!(
            fs::read_to_string(c.install.join(APP_EXE_NAME)).unwrap(),
            "old"
        );
    }

    /// 換版中斷後使用者以（沒有完成標記的）舊版安裝腳本重新安裝：絕不把新安裝移到 `.failed-*`。
    #[test]
    fn a_reinstall_without_the_sentinel_is_never_moved_aside() {
        for (tag, version) in [("reinstall-old", "0.5.0"), ("reinstall-newer", "0.7.0")] {
            let c = case(tag, SwapPhase::BackedUp);
            back_up(&c);
            make_build(&c.install, version, "fresh");
            assert!(!c.install.join(COMPLETE_MARKER).exists());
            let (outcome, relaunched, _) = run(&c, &lock_name(), None);
            if version == "0.5.0" {
                // 安裝目錄回到更新前的版本：新版留下的暫定結果改寫為「已還原」
                assert_eq!(done_kind(&outcome), Some(ApplyKind::RolledBack), "{tag}");
                assert_eq!(
                    take_last_result(&c.updates).and_then(|r| r.reason),
                    Some(ApplyReason::Interrupted)
                );
            } else {
                assert_eq!(outcome, RecoverOutcome::Done(None), "{tag}");
            }
            assert_eq!(relaunched, 0);
            assert_eq!(
                fs::read_to_string(c.install.join(APP_EXE_NAME)).unwrap(),
                "fresh",
                "{tag}: the fresh install stays where it is"
            );
            assert!(read_journal(&c.updates).is_none());
        }
    }

    /// 別次換版留下的快照不還原（不蓋掉之後的資料）；還原前的檔案另存。
    #[test]
    fn only_the_snapshot_of_this_swap_is_restored() {
        let c = case("snapshot-binding", SwapPhase::BackedUp);
        let other = snapshot::SnapshotBinding {
            swap_id: "swap-0".to_string(),
            ..binding(&c)
        };
        snapshot::take(&c.data, &c.updates, &other).unwrap();
        fs::write(c.data.join("layout.json"), "newer").unwrap();
        back_up(&c);
        let (outcome, ..) = run(&c, &lock_name(), None);
        assert_eq!(done_kind(&outcome), Some(ApplyKind::RolledBack));
        assert_eq!(
            fs::read_to_string(c.data.join("layout.json")).unwrap(),
            "newer",
            "a stale snapshot never overwrites newer data"
        );
        assert!(!snapshot::exists(&c.updates));
    }

    /// 沒有開始改名就中斷（started）：新版沒有執行過，不還原快照。
    #[test]
    fn cleanup_before_the_rename_leaves_data_alone() {
        let c = case("started-cleanup", SwapPhase::Started);
        snapshot::take(&c.data, &c.updates, &binding(&c)).unwrap();
        fs::write(c.data.join("layout.json"), "edited-later").unwrap();
        let (outcome, ..) = run(&c, &lock_name(), None);
        assert_eq!(outcome, RecoverOutcome::Done(None));
        assert_eq!(
            fs::read_to_string(c.data.join("layout.json")).unwrap(),
            "edited-later"
        );
        assert!(!c.data.join("layout.json.swap-1.pre-rollback").exists());
    }

    /// 無法還原（兩邊都不完整）時不從不完整的資料夾重新啟動任何程式。
    #[test]
    fn nothing_is_relaunched_from_an_incomplete_install() {
        let c = case("no-relaunch", SwapPhase::BackedUp);
        fs::remove_file(c.install.join(COMPLETE_MARKER)).unwrap();
        fs::write(c.install.join(VERSION_FILE_NAME), "0.6.0").unwrap();
        let (outcome, relaunched, retained) = run(&c, &lock_name(), None);
        assert_eq!(done_kind(&outcome), Some(ApplyKind::Failed));
        assert_eq!((relaunched, retained), (0, 1));
    }

    fn start(
        c: &Case,
        lock: &str,
        running: &str,
        ui_ready: bool,
    ) -> (RecoverOutcome, StartRecovery, u32) {
        let mut retained = 0;
        let (outcome, next) = recover_at_start(StartEnv {
            updates_dir: c.updates.clone(),
            data_dir: c.data.clone(),
            lock_name: lock.to_string(),
            trusted: vec![absolute(&c.install)],
            running_dir: Some(absolute(&c.install)),
            running_version: running.to_string(),
            ui_ready,
            retain: &mut |_| retained += 1,
            settle: |_| {},
        });
        (outcome, next, retained)
    }

    /// 換版已完成改名、新版 0.6.0 在安裝目錄（備份是舊版）。
    fn swapped_case(tag: &str) -> Case {
        let c = case(tag, SwapPhase::Swapped);
        back_up(&c);
        make_build(&c.install, "0.6.0", "new");
        fs::write(c.install.join(COMPLETE_MARKER), "ok").unwrap();
        fs::write(c.install.join(OWNER_MARKER), "ok").unwrap();
        snapshot::take(&c.data, &c.updates, &binding(&c)).unwrap();
        c
    }

    #[test]
    fn the_running_new_build_finishes_the_swap_only_after_the_ui_is_ready() {
        let c = swapped_case("start-new");
        let lock = lock_name();
        // 讀取設定之前：不動安裝目錄、日誌與快照都保留
        let (outcome, next, _) = start(&c, &lock, "0.6.0", false);
        assert_eq!(outcome, RecoverOutcome::Deferred);
        assert_eq!(next, StartRecovery::FinishWhenReady);
        assert!(journal_exists(&c.updates));
        assert!(snapshot::exists(&c.updates));
        assert_eq!(read_install_version(&c.install).as_deref(), Some("0.6.0"));
        // 介面就緒後：完成換版
        let (outcome, next, _) = start(&c, &lock, "0.6.0", true);
        assert_eq!(outcome, RecoverOutcome::Done(None));
        assert_eq!(next, StartRecovery::Nothing);
        assert!(!journal_exists(&c.updates));
        assert!(!snapshot::exists(&c.updates));
        assert_eq!(read_install_version(&c.install).as_deref(), Some("0.6.0"));
    }

    #[test]
    fn startup_never_rolls_back_the_folder_it_runs_from() {
        // 新版不完整（少了 `VERSION`）、備份完整：主程式外的復原會回滾，但主程式就在這個資料夾裡執行
        let c = case("start-in-place", SwapPhase::BackedUp);
        back_up(&c);
        fs::create_dir_all(&c.install).unwrap();
        fs::write(c.install.join(APP_EXE_NAME), "new").unwrap();
        fs::write(c.install.join(OWNER_MARKER), "ok").unwrap();
        let (outcome, next, retained) = start(&c, &lock_name(), "0.6.0", false);
        assert_eq!(outcome, RecoverOutcome::Deferred);
        assert_eq!(next, StartRecovery::Nothing);
        assert_eq!(retained, 1, "left for --recover");
        assert!(c.install.join(APP_EXE_NAME).is_file(), "not renamed");
        assert!(backup_dir_for(&c.install).is_dir());
        assert!(journal_exists(&c.updates));
    }

    #[test]
    fn startup_cleans_up_after_a_reinstall_without_the_sentinel() {
        // 使用者以舊版安裝腳本重新安裝了 0.7.0（沒有完成標記）：不移開、不還原快照，清掉日誌
        let c = case("start-reinstall", SwapPhase::Swapped);
        snapshot::take(&c.data, &c.updates, &binding(&c)).unwrap();
        fs::write(c.data.join("layout.json"), "v4").unwrap();
        make_build(&c.install, "0.7.0", "fresh");
        let _ = fs::remove_file(c.install.join(COMPLETE_MARKER));
        let (outcome, next, retained) = start(&c, &lock_name(), "0.7.0", false);
        assert_eq!(outcome, RecoverOutcome::Done(None));
        assert_eq!(next, StartRecovery::Nothing);
        assert_eq!(retained, 0);
        assert_eq!(read_install_version(&c.install).as_deref(), Some("0.7.0"));
        assert!(!journal_exists(&c.updates));
        assert_eq!(
            fs::read_to_string(c.data.join("layout.json")).unwrap(),
            "v4"
        );
    }

    #[test]
    fn recover_never_launches_or_moves_anything_while_deskkit_runs() {
        let c = case("app-running", SwapPhase::BackedUp);
        back_up(&c);
        let app_lock = lock_name();
        let Some(_running) = claim_lock(&app_lock) else {
            unreachable!("test lock is unique")
        };
        let mut verified = 0;
        let mut relaunched = 0;
        let mut retained = 0;
        let outcome = recover(&mut RecoverEnv {
            updates_dir: c.updates.clone(),
            data_dir: c.data.clone(),
            policy: FAST,
            lock_name: lock_name(),
            trusted: vec![absolute(&c.install)],
            verify: Some(&mut |_: &Path| {
                verified += 1;
                LaunchCheck::Healthy
            }),
            relaunch: &mut |_| relaunched += 1,
            retain: &mut |_| retained += 1,
            settle: |_| {},
            in_place: false,
            app_lock_name: Some(app_lock.clone()),
        });
        assert_eq!(outcome, RecoverOutcome::Deferred);
        assert_eq!(verified + relaunched, 0, "nothing launched");
        assert_eq!(retained, 1);
        assert!(!c.install.exists(), "the backup was not moved back");
        assert!(backup_dir_for(&c.install).is_dir());
        assert!(journal_exists(&c.updates));
    }

    /// 需要回滾、但安裝目錄裡有檔案被鎖住（例如防毒軟體掃描中）的換版；回傳鎖住檔案的控制代碼。
    fn locked_case(tag: &str) -> (Case, fs::File) {
        use std::os::windows::fs::OpenOptionsExt;
        let c = case(tag, SwapPhase::Swapped);
        back_up(&c);
        fs::create_dir_all(&c.install).unwrap();
        fs::write(c.install.join(OWNER_MARKER), "ok").unwrap();
        fs::write(c.install.join("scan.bin"), "x").unwrap();
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(c.install.join("scan.bin"))
            .unwrap();
        (c, held)
    }

    fn recover_locked(c: &Case, policy: RetryPolicy, retained: &mut u32) -> RecoverOutcome {
        recover(&mut RecoverEnv {
            updates_dir: c.updates.clone(),
            data_dir: c.data.clone(),
            policy,
            lock_name: lock_name(),
            trusted: vec![absolute(&c.install)],
            verify: None,
            relaunch: &mut |_| {},
            retain: &mut |_| *retained += 1,
            settle: |_| {},
            in_place: false,
            app_lock_name: None,
        })
    }

    #[test]
    fn a_locked_install_folder_is_left_for_recover_within_the_startup_budget() {
        let (c, _held) = locked_case("locked-rename");
        let started = std::time::Instant::now();
        let mut retained = 0;
        let outcome = recover_locked(&c, RetryPolicy::within(STARTUP_RETRY_BUDGET), &mut retained);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(2500),
            "{:?}",
            started.elapsed()
        );
        assert!(
            matches!(outcome, RecoverOutcome::Done(Some(_))),
            "{outcome:?}"
        );
        assert_eq!(retained, 1, "kept for --recover");
        assert!(journal_exists(&c.updates));
    }

    /// 同一次啟動的所有改名共用一個總時限：第一次 `recover` 用完預算後，第二次不再等待。
    #[test]
    fn recover_spends_one_shared_retry_budget() {
        let (first, _a) = locked_case("budget-a");
        let (second, _b) = locked_case("budget-b");
        let policy = RetryPolicy::within(std::time::Duration::from_millis(400));
        let started = std::time::Instant::now();
        let mut retained = 0;
        let _ = recover_locked(&first, policy, &mut retained);
        let spent = started.elapsed();
        assert!(spent >= std::time::Duration::from_millis(300), "{spent:?}");
        let again = std::time::Instant::now();
        let _ = recover_locked(&second, policy, &mut retained);
        assert!(
            again.elapsed() < std::time::Duration::from_millis(250),
            "the budget is total, not per call: {:?}",
            again.elapsed()
        );
        assert_eq!(retained, 2);
    }
}
