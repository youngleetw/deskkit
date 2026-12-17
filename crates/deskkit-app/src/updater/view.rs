//! 更新狀態對應到管理中心「軟體更新」卡片的內容（純函式；文案全部來自 `ui_copy`）。

#![forbid(unsafe_code)]

use deskkit_common::semver::Version;
use deskkit_common::ui_copy;
use deskkit_connect::updates::ReleaseInfo;
use deskkit_render::{
    ManagerUpdateAction, ManagerUpdateActivity, ManagerUpdateProgress, ManagerUpdateTone,
    ManagerUpdateView,
};

use super::UpdateState;
use crate::apply_update::{ApplyKind, ApplyRecord, SnapshotState};

/// [`update_view`] 需要的其他狀態。
#[derive(Debug, Clone, Default)]
pub struct ViewContext<'a> {
    /// 目前版本
    pub current: Option<&'a Version>,
    /// 是否為安裝程式安裝（可以安裝更新）
    pub can_install: bool,
    /// 上次更新的結果（尚未檢查時顯示）
    pub last_result: Option<&'a ApplyRecord>,
    /// 使用者略過的版本
    pub skipped: Option<&'a str>,
    /// 下載進度（已下載、總位元組）
    pub progress: Option<(u64, u64)>,
    /// 平滑後的剩餘秒數（下載中、速度穩定後才有）
    pub eta_secs: Option<u64>,
    /// 現在時間（UNIX 秒）
    pub now: u64,
}

/// 「剛剛」「5 分鐘前」「3 小時前」「2 天前」。
#[must_use]
pub fn relative_time(then_unix: u64, now_unix: u64) -> String {
    let elapsed = now_unix.saturating_sub(then_unix);
    match elapsed {
        0..60 => "剛剛".to_string(),
        60..3600 => format!("{} 分鐘前", elapsed / 60),
        3600..86_400 => format!("{} 小時前", elapsed / 3600),
        _ => format!("{} 天前", elapsed / 86_400),
    }
}

/// 位元組換成「12.3」（MB，一位小數；整數時不帶小數，例如「48」）。
#[must_use]
pub fn megabytes(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let mb = bytes as f64 / 1_048_576.0;
    let text = format!("{mb:.1}");
    text.strip_suffix(".0").map_or(text.clone(), str::to_string)
}

/// 「12.3 / 48 MB · 約剩 20 秒」；下載完成後是「正在驗證…」。
#[must_use]
pub fn progress_label(done: u64, total: u64, eta_secs: Option<u64>) -> String {
    if total > 0 && done >= total {
        return ui_copy::UPDATE_VERIFYING.to_string();
    }
    let mut text = ui_copy::UPDATE_PROGRESS
        .replace("{done}", &megabytes(done.min(total.max(done))))
        .replace("{total}", &megabytes(total));
    if let Some(eta) = eta_secs {
        text.push_str(&ui_copy::UPDATE_PROGRESS_ETA.replace("{eta}", &eta_text(eta)));
    }
    text
}

/// 「20 秒」「3 分鐘」（剩餘時間取整到使用者在意的精度）。
fn eta_text(secs: u64) -> String {
    match secs {
        0..5 => "5 秒".to_string(),
        5..60 => format!("{} 秒", secs.div_ceil(5) * 5),
        _ => format!("{} 分鐘", secs.div_ceil(60)),
    }
}

/// 下載進度的千分比。
#[must_use]
pub fn permille(done: u64, total: u64) -> u16 {
    if total == 0 {
        return 0;
    }
    u16::try_from(done.min(total).saturating_mul(1000) / total).unwrap_or(1000)
}

fn idle_title(current: &Version) -> String {
    ui_copy::UPDATE_ROW_TITLE.replace("{version}", &current.to_string())
}

fn set_retry(view: &mut ManagerUpdateView, title: &str, caption: &str, tone: ManagerUpdateTone) {
    view.title = title.to_string();
    view.caption = caption.to_string();
    view.button_label = ui_copy::UPDATE_BUTTON_RETRY.to_string();
    view.action = Some(ManagerUpdateAction::Check);
    view.tone = tone;
}

fn idle_view(view: &mut ManagerUpdateView, last: Option<&ApplyRecord>, current: &Version) {
    view.title = idle_title(current);
    match last {
        // 「已更新到 v…」只在主程式就是那個版本時顯示（例如暫定結果留下、之後又回到舊版時不顯示）
        Some(record) if record.kind == ApplyKind::Updated && record.to != current.to_string() => {}
        Some(record) if record.kind == ApplyKind::Updated => {
            view.title = ui_copy::UPDATE_UPDATED_TITLE.replace("{version}", &record.to);
            // 資料超過快照上限：更新完成，但提醒這次沒有還原用的備份
            view.caption = if record.snapshot == SnapshotState::Skipped {
                format!(
                    "{}；{}",
                    ui_copy::UPDATE_UPDATED_CAPTION,
                    ui_copy::UPDATE_REASON_SNAPSHOT_SKIPPED
                )
            } else {
                ui_copy::UPDATE_UPDATED_CAPTION.to_string()
            };
            view.caption_lines = 2;
            view.tone = ManagerUpdateTone::Success;
        }
        Some(record) => {
            view.title = ui_copy::UPDATE_RESULT_FAILED_TITLE.to_string();
            let reason = record
                .reason
                .map_or(ui_copy::UPDATE_REASON_LAUNCH_FAILED, |r| r.copy());
            view.caption = if record.kind == ApplyKind::RolledBack {
                ui_copy::UPDATE_RESULT_ROLLED_BACK
                    .replace("{version}", &current.to_string())
                    .replace("{reason}", reason)
            } else {
                reason.to_string()
            };
            view.caption_lines = 2;
            let data_note = match record.snapshot {
                SnapshotState::Taken => None,
                SnapshotState::Skipped => Some(ui_copy::UPDATE_ROLLBACK_DATA_NOT_RESTORED),
                SnapshotState::RestoreFailed => Some(ui_copy::UPDATE_ROLLBACK_DATA_RESTORE_FAILED),
            };
            if let (ApplyKind::RolledBack, Some(note)) = (record.kind, data_note) {
                // 舊版回來了，但設定與版面仍是新版改過的樣子
                let sep = if view.caption.ends_with('。') {
                    ""
                } else {
                    "。"
                };
                view.caption = format!("{}{sep}{note}", view.caption);
                view.caption_lines = 3;
            }
            view.tone = ManagerUpdateTone::Warning;
            // 下一步：看日誌或回報問題
            view.links.push((
                ui_copy::UPDATE_BUTTON_OPEN_LOGS.to_string(),
                ManagerUpdateAction::OpenLogs,
            ));
            view.links.push((
                ui_copy::UPDATE_BUTTON_REPORT.to_string(),
                ManagerUpdateAction::ReportIssue,
            ));
        }
        None => view.caption = ui_copy::UPDATE_NEVER_CHECKED.to_string(),
    }
}

fn available_view(view: &mut ManagerUpdateView, info: &ReleaseInfo, ctx: &ViewContext<'_>) {
    let version = info.version.to_string();
    if !ctx.can_install {
        // 開發建置：不能在這裡安裝，提供一般按鈕前往發行頁（沒有網址時不顯示按鈕）
        view.title = ui_copy::UPDATE_DOWNLOADABLE_TITLE.replace("{version}", &version);
        view.caption = ui_copy::UPDATE_UNSUPPORTED.to_string();
        view.caption_lines = 2;
        if info.notes_url.is_some() {
            view.button_label = ui_copy::UPDATE_BUTTON_OPEN_DOWNLOADS.to_string();
            view.action = Some(ManagerUpdateAction::OpenNotes);
        } else {
            view.button_label = String::new();
            view.action = None;
        }
        return;
    }
    view.title = ui_copy::UPDATE_AVAILABLE_TITLE.replace("{version}", &version);
    if info.bundle_size > 0 {
        view.title
            .push_str(&ui_copy::UPDATE_SIZE_SUFFIX.replace("{size}", &megabytes(info.bundle_size)));
    }
    let skipped = ctx.skipped == Some(version.as_str());
    view.caption = if skipped {
        ui_copy::UPDATE_SKIPPED_CAPTION.to_string()
    } else if info.notes_summary.is_empty() {
        ui_copy::UPDATE_AVAILABLE_NO_NOTES.to_string()
    } else {
        info.notes_summary.clone()
    };
    view.caption_lines = 2;
    view.button_label = ui_copy::UPDATE_BUTTON_INSTALL.to_string();
    view.action = Some(ManagerUpdateAction::Install);
    view.tone = ManagerUpdateTone::Highlight;
    view.badge = !skipped;
    if info.notes_url.is_some() {
        view.links.push((
            ui_copy::UPDATE_BUTTON_NOTES.to_string(),
            ManagerUpdateAction::OpenNotes,
        ));
    }
    if !skipped {
        view.links.push((
            ui_copy::UPDATE_BUTTON_SKIP.to_string(),
            ManagerUpdateAction::SkipVersion,
        ));
    }
}

/// 把狀態對應到管理中心的更新卡片。
#[must_use]
pub fn update_view(state: &UpdateState, ctx: &ViewContext<'_>) -> ManagerUpdateView {
    let fallback = Version::new(0, 0, 0);
    let current = ctx.current.unwrap_or(&fallback);
    let mut view = ManagerUpdateView {
        title: idle_title(current),
        ..ManagerUpdateView::default()
    };
    match state {
        UpdateState::Idle => idle_view(&mut view, ctx.last_result, current),
        UpdateState::Checking => {
            view.caption = ui_copy::UPDATE_CHECKING.to_string();
            // 轉圈取代停用的按鈕
            view.button_label = String::new();
            view.action = None;
            view.activity = ManagerUpdateActivity::Spinner;
        }
        UpdateState::UpToDate { checked_unix } => {
            view.title = ui_copy::UPDATE_LATEST_TITLE.to_string();
            view.caption = ui_copy::UPDATE_UP_TO_DATE
                .replace("{version}", &current.to_string())
                .replace("{when}", &relative_time(*checked_unix, ctx.now));
        }
        UpdateState::Available(info) => available_view(&mut view, info, ctx),
        UpdateState::Downloading(info) => {
            view.title =
                ui_copy::UPDATE_DOWNLOADING_TITLE.replace("{version}", &info.version.to_string());
            view.caption = ui_copy::UPDATE_DOWNLOADING.to_string();
            view.button_label = ui_copy::UPDATE_BUTTON_CANCEL.to_string();
            view.action = Some(ManagerUpdateAction::Cancel);
            let (done, total) = ctx.progress.unwrap_or((0, info.bundle_size));
            view.progress = Some(ManagerUpdateProgress {
                permille: permille(done, total),
                label: progress_label(done, total, ctx.eta_secs),
            });
            // 下載中仍是「有新版本」：側邊欄的藍點不消失
            view.badge = true;
        }
        UpdateState::ReadyToInstall { prepared, deferred } => {
            view.title = ui_copy::UPDATE_READY_TITLE
                .replace("{version}", &prepared.staged.version.to_string());
            view.caption = if *deferred {
                ui_copy::UPDATE_READY_DEFERRED_CAPTION
            } else {
                ui_copy::UPDATE_READY_CAPTION
            }
            .to_string();
            view.button_label = ui_copy::UPDATE_BUTTON_RESTART.to_string();
            view.action = Some(ManagerUpdateAction::RestartToUpdate);
            view.tone = ManagerUpdateTone::Highlight;
            view.badge = true;
            if !*deferred {
                view.links.push((
                    ui_copy::UPDATE_BUTTON_LATER.to_string(),
                    ManagerUpdateAction::Later,
                ));
            }
        }
        UpdateState::Installing(version) => {
            view.title =
                ui_copy::UPDATE_INSTALLING_TITLE.replace("{version}", &version.to_string());
            view.caption = ui_copy::UPDATE_INSTALLING.to_string();
            view.button_label = String::new();
            view.action = None;
            view.activity = ManagerUpdateActivity::Indeterminate;
        }
        // 離線與一般失敗不是使用者或 DeskKit 的錯：一般語氣；只有校驗碼不符與更新沒有完成用警示
        UpdateState::Offline => set_retry(
            &mut view,
            ui_copy::UPDATE_OFFLINE_TITLE,
            ui_copy::UPDATE_OFFLINE,
            ManagerUpdateTone::Normal,
        ),
        UpdateState::HashMismatch => set_retry(
            &mut view,
            ui_copy::UPDATE_HASH_MISMATCH_TITLE,
            ui_copy::UPDATE_HASH_MISMATCH,
            ManagerUpdateTone::Warning,
        ),
        UpdateState::Failed(reason) => set_retry(
            &mut view,
            ui_copy::UPDATE_FAILED_TITLE,
            reason,
            ManagerUpdateTone::Normal,
        ),
    }
    view
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_times_sizes_and_progress_labels() {
        assert_eq!(relative_time(100, 110), "剛剛");
        assert_eq!(relative_time(0, 600), "10 分鐘前");
        assert_eq!(relative_time(0, 7200), "2 小時前");
        assert_eq!(relative_time(0, 3 * 86_400), "3 天前");
        assert_eq!(progress_label(12_897_485, 50_331_648, None), "12.3 / 48 MB");
        assert_eq!(
            progress_label(12_897_485, 50_331_648, Some(18)),
            "12.3 / 48 MB · 約剩 20 秒"
        );
        assert_eq!(
            progress_label(1, 50_331_648, Some(150)),
            "0 / 48 MB · 約剩 3 分鐘"
        );
        assert_eq!(progress_label(48, 48, Some(3)), "正在驗證…");
        assert_eq!(megabytes(1_572_864), "1.5");
        assert_eq!(permille(0, 0), 0);
        assert_eq!(permille(50, 100), 500);
        assert_eq!(permille(200, 100), 1000);
    }

    #[test]
    fn idle_and_latest_titles_name_the_app_and_version() {
        let current = Version::new(0, 5, 0);
        let ctx = ViewContext {
            current: Some(&current),
            can_install: true,
            now: 1000,
            ..ViewContext::default()
        };
        assert_eq!(
            update_view(&UpdateState::Idle, &ctx).title,
            "DeskKit v0.5.0"
        );
        let latest = update_view(&UpdateState::UpToDate { checked_unix: 400 }, &ctx);
        assert_eq!(latest.title, "DeskKit 已是最新版本");
        assert_eq!(latest.caption, "v0.5.0 · 10 分鐘前檢查");
        let offline = update_view(&UpdateState::Offline, &ctx);
        assert_eq!(
            offline.tone,
            ManagerUpdateTone::Normal,
            "offline is not an alarm"
        );
        assert_eq!(
            update_view(&UpdateState::HashMismatch, &ctx).tone,
            ManagerUpdateTone::Warning
        );
    }

    #[test]
    fn the_last_result_names_what_happened_to_the_data_snapshot() {
        let caption = |kind, snapshot| {
            // 更新完成時主程式就是新版；還原時是舊版
            let current = if kind == ApplyKind::Updated {
                Version::new(0, 6, 0)
            } else {
                Version::new(0, 5, 0)
            };
            let record = ApplyRecord {
                kind,
                from: "0.5.0".to_string(),
                to: "0.6.0".to_string(),
                reason: (kind != ApplyKind::Updated)
                    .then_some(crate::apply_update::ApplyReason::NotReady),
                detail: String::new(),
                snapshot,
            };
            let mut view = ManagerUpdateView::default();
            idle_view(&mut view, Some(&record), &current);
            view.caption
        };
        assert_eq!(
            caption(ApplyKind::Updated, SnapshotState::Taken),
            ui_copy::UPDATE_UPDATED_CAPTION
        );
        // 「已更新到 v0.6.0」但主程式是 v0.5.0（暫定結果留下、又回到舊版）：不顯示
        let stale = ApplyRecord {
            kind: ApplyKind::Updated,
            from: "0.5.0".to_string(),
            to: "0.6.0".to_string(),
            reason: None,
            detail: String::new(),
            snapshot: SnapshotState::Taken,
        };
        let mut view = ManagerUpdateView::default();
        let old_build = Version::new(0, 5, 0);
        idle_view(&mut view, Some(&stale), &old_build);
        assert_eq!(view.title, idle_title(&old_build));
        assert_ne!(view.tone, ManagerUpdateTone::Success);
        assert!(
            caption(ApplyKind::Updated, SnapshotState::Skipped)
                .ends_with(ui_copy::UPDATE_REASON_SNAPSHOT_SKIPPED)
        );
        let restored = caption(ApplyKind::RolledBack, SnapshotState::Taken);
        assert!(!restored.contains("64 MB") && !restored.contains("還原，目前"));
        let skipped = caption(ApplyKind::RolledBack, SnapshotState::Skipped);
        assert!(skipped.ends_with(ui_copy::UPDATE_ROLLBACK_DATA_NOT_RESTORED));
        // 寫回失敗：不提 64 MB，說明目前的檔案留在原處
        let failed = caption(ApplyKind::RolledBack, SnapshotState::RestoreFailed);
        assert!(failed.ends_with(ui_copy::UPDATE_ROLLBACK_DATA_RESTORE_FAILED));
        assert!(!failed.contains("64 MB"));
    }
}
