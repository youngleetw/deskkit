//! 意外結束後的復原與安全模式（`FP-18`／`A12`）。
//!
//! - **工作階段標記**：常駐模式啟動時寫入 `session.running`（第一行為啟動時間），正常結束時刪除。
//!   panic 鉤子與原生例外處理會在其中附加 `crashed=<秒>`（見 `deskkit_desktop::set_session_marker`）。
//! - **只把「這個工作階段真的當機」算進去**：標記仍在且含 `crashed=` 行，或這次是 Windows 在
//!   當機／無回應後以 `--restarted` 重新啟動（涵蓋 fail-fast、堆積損毀等寫不出紀錄的情況），
//!   才算一次意外結束。被工作管理員結束、斷電等只記錄在日誌，不打擾使用者；判斷不看當機資料夾，
//!   因此不受其他 DeskKit 行程（預覽、驗證）寫出的紀錄或時鐘調整影響。
//! - **安全模式**：連續 [`SAFE_MODE_CRASH_THRESHOLD`] 次意外結束後，下次啟動暫停載入使用者安裝的
//!   第三方小工具（內建小工具照常）；使用者可逐一載入，或在管理中心「全部重新啟用」。
//! - **找出原因**：安全模式中逐一載入後又意外結束時，把最後載入的那一個標為「可能導致意外結束」並
//!   讓它保持暫停（其餘已載入的照常），避免使用者允許的小工具讓 DeskKit 每次啟動都當機。
//! - **登出／關機不算**：Windows 詢問登出或關機時在標記附加 `ended=<秒>`；之後即使行程來不及
//!   正常結束就被系統終止，下次啟動也視為正常結束。
//! - **觀察期**：離開安全模式後 [`PROBATION`] 內再當機一次就回到安全模式（不必再當機三次）。
//! - **穩定後歸零**：這次執行滿 [`STABLE_SESSION`] 後，連續次數歸零（偶發一次不會累積成安全模式）。
//!
//! 狀態檔 `recovery.state` 為簡單的 `鍵=值` 文字（不需額外相依），所有判斷都是可單元測試的純函式。

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use deskkit_render::ManagerRecoveryNotice;

/// 連續意外結束幾次後進入安全模式。
pub const SAFE_MODE_CRASH_THRESHOLD: u32 = 3;
/// 這次執行穩定多久後，把連續意外結束次數歸零。
pub const STABLE_SESSION: Duration = Duration::from_secs(5 * 60);
/// 離開安全模式後的觀察期：期間內再意外結束一次就回到安全模式。
pub const PROBATION: Duration = Duration::from_secs(10 * 60);
/// 「已自動重新開啟」提示保留多久（過期後不再顯示過時的發生時間）。
const RECOVERED_NOTICE_TTL_SECS: u64 = 24 * 60 * 60;
/// Windows 自動重新啟動時附加的命令列參數。
pub const RESTARTED_ARG: &str = "--restarted";

const MARKER_FILE: &str = "session.running";
const STATE_FILE: &str = "recovery.state";

/// 上一次執行是怎麼結束的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviousSession {
    /// 正常結束（或第一次執行）
    Clean,
    /// 當機（工作階段標記記有當機，或由 Windows 在當機後重新啟動）
    Crashed {
        /// 當機時間（Unix 秒）
        at_unix: u64,
        /// 是否由 Windows 自動重新啟動（否則為使用者自行開啟）
        auto_restarted: bool,
    },
    /// 沒有正常結束、但也沒有當機跡象（被強制結束、斷電、登出時被系統終止）
    EndedUnexpectedly,
}

/// 管理中心要顯示的提示種類（持久化，直到使用者關閉）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PendingNotice {
    /// 不顯示
    #[default]
    None,
    /// 已自動復原
    Recovered,
    /// 安全模式
    SafeMode,
}

/// 持久化的復原狀態。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CrashState {
    /// 連續意外結束次數（正常結束或穩定執行後歸零）
    pub consecutive_crashes: u32,
    /// 最近一次意外結束的時間（Unix 秒）
    pub last_crash_unix: u64,
    /// 最近一次意外結束後是否由 Windows 自動重新啟動
    pub auto_restarted: bool,
    /// 是否處於安全模式（暫停載入第三方小工具）
    pub safe_mode: bool,
    /// 尚未被使用者關閉的提示
    pub notice: PendingNotice,
    /// 安全模式中使用者已逐一允許載入的第三方小工具 ID（依允許順序）
    pub allowed: Vec<String>,
    /// 安全模式中最後允許載入、之後又意外結束的小工具 ID（保持暫停並提醒使用者）
    pub suspect: Option<String>,
}

/// 依工作階段標記內容判斷上一次怎麼結束。
///
/// `marker` 為標記檔內容（`None`＝不存在，表示正常結束）；`restarted_by_os` 為這次是否由
/// Windows 以 [`RESTARTED_ARG`] 重新啟動；`now_unix` 用於沒有確切當機時間的情況。
/// 損毀（例如斷電後內容為空）的標記不算當機；含 `ended=`（Windows 登出／關機）而沒有
/// `crashed=` 的標記視為正常結束。
#[must_use]
pub fn classify_previous_session(
    marker: Option<&str>,
    restarted_by_os: bool,
    now_unix: u64,
) -> PreviousSession {
    let Some(text) = marker else {
        return PreviousSession::Clean;
    };
    let crashed_at = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("crashed=")?.parse::<u64>().ok())
        .max();
    // 最後一筆登出／關機紀錄之後沒有「登出取消」紀錄，才視為隨工作階段結束
    let last_line_with = |prefix: &str| {
        text.lines()
            .enumerate()
            .filter(|(_, line)| line.trim().starts_with(prefix))
            .map(|(i, _)| i)
            .last()
    };
    let last_ended = last_line_with("ended=");
    let last_resumed = last_line_with("resumed=");
    let session_ended = match (last_ended, last_resumed) {
        (Some(ended), Some(resumed)) => ended > resumed,
        (ended, _) => ended.is_some(),
    };
    if crashed_at.is_none() && session_ended {
        return PreviousSession::Clean;
    }
    match (crashed_at, restarted_by_os) {
        (Some(at_unix), auto_restarted) => PreviousSession::Crashed {
            at_unix,
            auto_restarted,
        },
        // 寫不出紀錄的當機（fail-fast、堆積損毀）或無回應：Windows 重新啟動本身就是證據
        (None, true) => PreviousSession::Crashed {
            at_unix: now_unix,
            auto_restarted: true,
        },
        (None, false) => PreviousSession::EndedUnexpectedly,
    }
}

/// 依上一次的結束方式更新狀態（測試用：上一次沒有逐一載入任何小工具）。
#[cfg(test)]
#[must_use]
pub fn next_state(prev: CrashState, session: PreviousSession) -> CrashState {
    next_state_after(prev, session, &[])
}

/// 依上一次的結束方式更新狀態；`loaded_in_session` 為上一次工作階段中使用者逐一允許載入的
/// 小工具（工作階段標記的 `loaded=` 行，依時間順序）。
#[must_use]
pub fn next_state_after(
    prev: CrashState,
    session: PreviousSession,
    loaded_in_session: &[String],
) -> CrashState {
    match session {
        PreviousSession::Clean => CrashState {
            consecutive_crashes: 0,
            // 已正常執行過一次：過時的「已重新開啟」提示不再顯示（安全模式提示保留到使用者處理）
            notice: match prev.notice {
                PendingNotice::Recovered => PendingNotice::None,
                other => other,
            },
            ..prev
        },
        PreviousSession::EndedUnexpectedly => prev,
        PreviousSession::Crashed {
            at_unix,
            auto_restarted,
        } => {
            let consecutive = prev.consecutive_crashes.saturating_add(1);
            let safe_mode = prev.safe_mode || consecutive >= SAFE_MODE_CRASH_THRESHOLD;
            let mut allowed = prev.allowed;
            let mut suspect = prev.suspect;
            if safe_mode && !prev.safe_mode {
                // 新進入安全模式：重新開始逐一載入
                allowed.clear();
                suspect = None;
            } else if prev.safe_mode {
                // 安全模式中又意外結束：當機的那次工作階段中最後允許載入的那一個最可疑——收回允許、
                // 維持暫停並標示（否則它會讓 DeskKit 每次啟動都當機）。那次沒有載入任何小工具時，
                // 原因不在新載入的第三方，先前已穩定執行的小工具不受牽連。
                if let Some(last) = loaded_in_session
                    .iter()
                    .rev()
                    .find(|id| allowed.contains(id))
                    .cloned()
                {
                    allowed.retain(|id| *id != last);
                    suspect = Some(last);
                }
            }
            CrashState {
                consecutive_crashes: consecutive,
                last_crash_unix: at_unix,
                auto_restarted,
                safe_mode,
                notice: if safe_mode {
                    PendingNotice::SafeMode
                } else {
                    PendingNotice::Recovered
                },
                allowed,
                suspect,
            }
        }
    }
}

/// 解析 `recovery.state`；不認得的鍵與損毀的值忽略（回到預設值）。
#[must_use]
pub fn parse_state(text: &str) -> CrashState {
    let mut state = CrashState::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "consecutive_crashes" => {
                state.consecutive_crashes = value.parse().unwrap_or(0);
            }
            "last_crash_unix" => state.last_crash_unix = value.parse().unwrap_or(0),
            "auto_restarted" => state.auto_restarted = value == "1",
            "safe_mode" => state.safe_mode = value == "1",
            "notice" => {
                state.notice = match value {
                    "recovered" => PendingNotice::Recovered,
                    "safe_mode" => PendingNotice::SafeMode,
                    _ => PendingNotice::None,
                };
            }
            "allowed" => {
                state.allowed = value
                    .split(',')
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            "suspect" if !value.is_empty() => state.suspect = Some(value.to_string()),
            _ => {}
        }
    }
    state
}

/// 把狀態寫成 `recovery.state` 的內容。
#[must_use]
pub fn format_state(state: &CrashState) -> String {
    let notice = match state.notice {
        PendingNotice::None => "none",
        PendingNotice::Recovered => "recovered",
        PendingNotice::SafeMode => "safe_mode",
    };
    format!(
        "consecutive_crashes={}\nlast_crash_unix={}\nauto_restarted={}\nsafe_mode={}\nnotice={notice}\nallowed={}\nsuspect={}\n",
        state.consecutive_crashes,
        state.last_crash_unix,
        u8::from(state.auto_restarted),
        u8::from(state.safe_mode),
        state.allowed.join(","),
        state.suspect.as_deref().unwrap_or(""),
    )
}

/// 由 1970-01-01 起算的天數換算為（年, 月, 日）（Howard Hinnant 的 `civil_from_days`）。
#[must_use]
#[allow(
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation
)]
pub const fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 給使用者看的發生時間：「今天 14:32」「昨天 09:05」或「12/14 14:32」（依本機時區）。
#[must_use]
#[allow(clippy::cast_possible_wrap)]
pub fn format_when(at_unix: u64, now_unix: u64, utc_offset_minutes: i32) -> String {
    let offset = i64::from(utc_offset_minutes) * 60;
    let local_at = at_unix as i64 + offset;
    let local_now = now_unix as i64 + offset;
    let day_at = local_at.div_euclid(86_400);
    let day_now = local_now.div_euclid(86_400);
    let secs_of_day = local_at.rem_euclid(86_400);
    let (hh, mm) = (secs_of_day / 3_600, (secs_of_day % 3_600) / 60);
    match day_now - day_at {
        0 => format!("今天 {hh:02}:{mm:02}"),
        1 => format!("昨天 {hh:02}:{mm:02}"),
        _ => {
            let (_, month, day) = civil_from_days(day_at);
            format!("{month}/{day} {hh:02}:{mm:02}")
        }
    }
}

/// 管理中心卡片的內容（`notice` 為 `None` 或「已重新開啟」提示超過 24 小時時不顯示）。
#[must_use]
pub fn notice_view(
    state: &CrashState,
    now_unix: u64,
    utc_offset_minutes: i32,
    has_reports: bool,
) -> Option<ManagerRecoveryNotice> {
    match state.notice {
        PendingNotice::None => None,
        PendingNotice::Recovered
            if now_unix.saturating_sub(state.last_crash_unix) > RECOVERED_NOTICE_TTL_SECS =>
        {
            None
        }
        PendingNotice::Recovered => Some(ManagerRecoveryNotice::Recovered {
            when: format_when(state.last_crash_unix, now_unix, utc_offset_minutes),
            auto_restarted: state.auto_restarted,
            has_reports,
        }),
        PendingNotice::SafeMode => Some(ManagerRecoveryNotice::SafeMode {
            crashes: state.consecutive_crashes.max(SAFE_MODE_CRASH_THRESHOLD),
            has_reports,
            suspect: state.suspect.clone(),
        }),
    }
}

/// 啟動時系統通知的（標題, 內文）：只在進入安全模式或 Windows 自動重新啟動時通知
/// （使用者自行重新開啟時，管理中心的卡片已足夠，不另外打擾）。
#[must_use]
pub const fn startup_notification(
    session: PreviousSession,
    state: &CrashState,
) -> Option<(&'static str, &'static str)> {
    match session {
        PreviousSession::Crashed { .. } if state.safe_mode => Some((
            "DeskKit 正在安全模式中執行",
            "因連續意外結束，已暫停你另外安裝的小工具。按一下以查看。",
        )),
        PreviousSession::Crashed {
            auto_restarted: true,
            ..
        } => Some((
            "DeskKit 已自動重新開啟",
            "先前意外結束，桌面版面與設定都已保留。",
        )),
        _ => None,
    }
}

/// 啟動時的判斷結果（[`begin_at`] 的回傳）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeginOutcome {
    /// 上一次怎麼結束
    pub session: PreviousSession,
    /// 更新後的狀態
    pub state: CrashState,
}

/// [`begin`] 的檔案部分（可用暫存資料夾測試）：讀標記與狀態、判斷、寫回狀態與新的標記。
pub fn begin_at(data_dir: &Path, restarted_by_os: bool, now_unix: u64) -> BeginOutcome {
    let _ = fs::create_dir_all(data_dir);
    let marker_path = data_dir.join(MARKER_FILE);
    let marker = fs::read_to_string(&marker_path).ok();
    let session = classify_previous_session(marker.as_deref(), restarted_by_os, now_unix);
    let previous = fs::read_to_string(data_dir.join(STATE_FILE))
        .map(|text| parse_state(&text))
        .unwrap_or_default();
    let loaded: Vec<String> = marker
        .as_deref()
        .map(|text| {
            text.lines()
                .filter_map(|line| line.trim().strip_prefix("loaded="))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let state = next_state_after(previous.clone(), session, &loaded);
    if state != previous {
        save_state(data_dir, &state);
    }
    if let Err(err) = fs::write(&marker_path, format!("{now_unix}\n")) {
        tracing::warn!(error = %err, "無法寫入工作階段標記；下次將無法偵測意外結束");
    }
    BeginOutcome { session, state }
}

/// 在工作階段標記附加一行（標記不存在時不建立）。
fn append_marker_line(data_dir: &Path, line: &str) {
    use std::io::Write as _;
    if let Ok(mut file) = fs::OpenOptions::new()
        .append(true)
        .open(data_dir.join(MARKER_FILE))
    {
        let _ = writeln!(file, "{line}");
    }
}

/// [`mark_session_ending`] 的檔案部分：在工作階段標記附加 `ended=<秒>`。
pub fn mark_session_ending_at(data_dir: &Path, now_unix: u64) {
    append_marker_line(data_dir, &format!("ended={now_unix}"));
}

/// [`mark_session_resumed`] 的檔案部分：在工作階段標記附加 `resumed=<秒>`。
pub fn mark_session_resumed_at(data_dir: &Path, now_unix: u64) {
    append_marker_line(data_dir, &format!("resumed={now_unix}"));
}

/// [`end_clean`] 的檔案部分：刪除工作階段標記。
pub fn end_clean_at(data_dir: &Path) {
    let _ = fs::remove_file(data_dir.join(MARKER_FILE));
}

fn save_state(data_dir: &Path, state: &CrashState) {
    let path = data_dir.join(STATE_FILE);
    if let Err(err) =
        deskkit_common::atomic_file::write_atomic(&path, format_state(state).as_bytes(), false)
    {
        tracing::warn!(error = %err, path = %path.display(), "無法寫入復原狀態檔");
    }
}

// ───────────────────────── 執行期狀態（UI 執行緒使用） ─────────────────────────

/// 是否處於安全模式（快速路徑；逐一允許的清單在 [`Runtime`]）。
static SAFE_MODE: AtomicBool = AtomicBool::new(false);

struct Runtime {
    data_dir: PathBuf,
    crash_dir: PathBuf,
    state: CrashState,
    /// 到這個時間點仍在執行，就把連續意外結束次數歸零（`None`＝已處理）
    stable_after: Option<Instant>,
}

static RUNTIME: Mutex<Option<Runtime>> = Mutex::new(None);

fn with_runtime<T>(f: impl FnOnce(&mut Runtime) -> T) -> Option<T> {
    let mut guard = RUNTIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.as_mut().map(f)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// 常駐模式啟動時呼叫：判斷上一次是否意外結束、更新狀態、寫入這次的工作階段標記，
/// 並讓當機處理把當機記進標記。回傳需要顯示的系統通知（標題, 內文）。
pub fn begin(
    data_dir: &Path,
    crash_dir: &Path,
    restarted_by_os: bool,
) -> Option<(&'static str, &'static str)> {
    let BeginOutcome { session, state } = begin_at(data_dir, restarted_by_os, now_unix());
    deskkit_desktop::set_session_marker(data_dir.join(MARKER_FILE));
    match session {
        PreviousSession::Clean => {}
        PreviousSession::EndedUnexpectedly => {
            tracing::info!("上一次執行沒有正常結束（沒有當機跡象：可能被強制結束或斷電）");
        }
        PreviousSession::Crashed {
            at_unix,
            auto_restarted,
        } => tracing::warn!(
            at_unix,
            auto_restarted,
            consecutive = state.consecutive_crashes,
            safe_mode = state.safe_mode,
            "上一次執行意外結束"
        ),
    }
    SAFE_MODE.store(state.safe_mode, Ordering::Release);
    let notification = startup_notification(session, &state);
    *RUNTIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Runtime {
        data_dir: data_dir.to_path_buf(),
        crash_dir: crash_dir.to_path_buf(),
        state,
        stable_after: Some(Instant::now() + STABLE_SESSION),
    });
    notification
}

/// 主迴圈定期呼叫：穩定執行滿 [`STABLE_SESSION`]（離開安全模式後為 [`PROBATION`]）時，
/// 把連續意外結束次數歸零（每段期間只做一次）。
pub fn note_stable(now: Instant) {
    let _ = with_runtime(|rt| {
        let Some(after) = rt.stable_after else {
            return;
        };
        if now < after {
            return;
        }
        rt.stable_after = None;
        if rt.state.consecutive_crashes > 0 {
            rt.state.consecutive_crashes = 0;
            save_state(&rt.data_dir, &rt.state);
            tracing::info!("已穩定執行：連續意外結束次數歸零");
        }
    });
}

/// 下一次需要 [`note_stable`] 的時間（一次性；已歸零或未追蹤工作階段時 `None`，`FP-11`）。
#[must_use]
pub fn stable_due() -> Option<Instant> {
    with_runtime(|rt| rt.stable_after).flatten()
}

/// 正常結束：刪除工作階段標記並解除自動重新啟動的註冊（在資料寫入完成後、停止背景執行緒前呼叫）。
pub fn end_clean() {
    let _ = with_runtime(|rt| end_clean_at(&rt.data_dir));
    deskkit_desktop::unregister_application_restart();
}

/// Windows 詢問登出或關機（`WM_QUERYENDSESSION`）時呼叫：資料已寫完，之後即使來不及正常結束
/// 就被系統終止也不算意外結束。登出若被取消，DeskKit 繼續執行，之後的當機仍會附加 `crashed=`
/// 而被正確判定。
pub fn mark_session_ending() {
    let _ = with_runtime(|rt| mark_session_ending_at(&rt.data_dir, now_unix()));
}

/// 登出或關機被取消（`WM_ENDSESSION` 且 `wParam` 為假）：DeskKit 繼續執行，之後若無回應或
/// 寫不出紀錄的當機而被 Windows 重新啟動，仍要算作意外結束。
pub fn mark_session_resumed() {
    let _ = with_runtime(|rt| mark_session_resumed_at(&rt.data_dir, now_unix()));
}

/// 是否處於安全模式。
#[must_use]
pub fn safe_mode_active() -> bool {
    SAFE_MODE.load(Ordering::Acquire)
}

/// 安全模式是否暫停載入這個第三方小工具（已逐一允許的不暫停）。
#[must_use]
pub fn safe_mode_blocks(widget_id: &str) -> bool {
    safe_mode_active()
        && with_runtime(|rt| !rt.state.allowed.iter().any(|id| id == widget_id)).unwrap_or(true)
}

/// 安全模式中逐一允許載入一個第三方小工具（持久化：下次啟動仍允許）。
pub fn allow_in_safe_mode(widget_id: &str) {
    let _ = with_runtime(|rt| {
        if !rt.state.allowed.iter().any(|id| id == widget_id) {
            rt.state.allowed.push(widget_id.to_string());
            // 記進這次的工作階段標記：若這次當機，就知道是載入了哪一個之後
            append_marker_line(&rt.data_dir, &format!("loaded={widget_id}"));
            // 使用者看過提醒仍要載入可疑的小工具：不再標示（若又當機，會再次被標出）
            if rt.state.suspect.as_deref() == Some(widget_id) {
                rt.state.suspect = None;
            }
            save_state(&rt.data_dir, &rt.state);
            tracing::info!(widget_id, "安全模式：使用者允許載入此第三方小工具");
        }
    });
}

/// 管理中心目前要顯示的復原提示。
#[must_use]
pub fn manager_notice() -> Option<ManagerRecoveryNotice> {
    with_runtime(|rt| {
        let has_reports = fs::read_dir(&rt.crash_dir).is_ok_and(|mut entries| {
            entries.any(|e| e.is_ok_and(|e| e.file_name().to_string_lossy().starts_with("crash-")))
        });
        notice_view(
            &rt.state,
            now_unix(),
            deskkit_connect::local_utc_offset_minutes(),
            has_reports,
        )
    })
    .flatten()
}

/// 使用者關閉復原提示（安全模式提示只能以 [`exit_safe_mode`] 結束）。
pub fn dismiss_notice() {
    let _ = with_runtime(|rt| {
        if rt.state.notice == PendingNotice::Recovered {
            rt.state.notice = PendingNotice::None;
            save_state(&rt.data_dir, &rt.state);
        }
    });
}

/// 離開安全模式：重新載入全部第三方小工具並進入觀察期——[`PROBATION`] 內再意外結束一次
/// 就回到安全模式；觀察期平安度過後連續次數歸零。
pub fn exit_safe_mode() {
    SAFE_MODE.store(false, Ordering::Release);
    let _ = with_runtime(|rt| {
        rt.state.safe_mode = false;
        rt.state.consecutive_crashes = SAFE_MODE_CRASH_THRESHOLD - 1;
        rt.state.notice = PendingNotice::None;
        rt.state.allowed.clear();
        rt.state.suspect = None;
        rt.stable_after = Some(Instant::now() + PROBATION);
        save_state(&rt.data_dir, &rt.state);
    });
    tracing::info!("使用者離開安全模式：重新載入第三方小工具（觀察期 10 分鐘）");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("deskkit-recovery-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn classifies_previous_session_from_marker_only() {
        assert_eq!(
            classify_previous_session(None, true, 9),
            PreviousSession::Clean
        );
        assert_eq!(
            classify_previous_session(Some("100\ncrashed=150\n"), false, 9),
            PreviousSession::Crashed {
                at_unix: 150,
                auto_restarted: false
            }
        );
        // 寫不出紀錄的當機：Windows 重新啟動本身就是證據
        assert_eq!(
            classify_previous_session(Some("100\n"), true, 9),
            PreviousSession::Crashed {
                at_unix: 9,
                auto_restarted: true
            }
        );
        assert_eq!(
            classify_previous_session(Some("100\n"), false, 9),
            PreviousSession::EndedUnexpectedly
        );
        // 斷電後損毀（空白或亂碼）的標記不算當機
        assert_eq!(
            classify_previous_session(Some("\0\0\0"), false, 9),
            PreviousSession::EndedUnexpectedly
        );
        assert_eq!(
            classify_previous_session(Some("crashed=garbage"), false, 9),
            PreviousSession::EndedUnexpectedly
        );
    }

    #[test]
    fn consecutive_crashes_escalate_to_safe_mode_and_clean_exit_resets_count() {
        let crash = |at| PreviousSession::Crashed {
            at_unix: at,
            auto_restarted: true,
        };
        let mut state = CrashState::default();
        state = next_state(state, crash(1));
        assert_eq!(state.consecutive_crashes, 1);
        assert_eq!(state.notice, PendingNotice::Recovered);
        assert!(!state.safe_mode);
        // 被強制結束不影響次數
        state = next_state(state, PreviousSession::EndedUnexpectedly);
        assert_eq!(state.consecutive_crashes, 1);
        state = next_state(state, crash(2));
        assert!(!state.safe_mode);
        state.allowed.push("stale".into());
        state = next_state(state, crash(3));
        assert!(state.safe_mode);
        assert_eq!(state.notice, PendingNotice::SafeMode);
        assert_eq!(state.last_crash_unix, 3);
        assert!(state.allowed.is_empty(), "新進入安全模式要重新逐一載入");
        // 正常結束只歸零次數；安全模式與提示保留到使用者處理
        state = next_state(state, PreviousSession::Clean);
        assert_eq!(state.consecutive_crashes, 0);
        assert!(state.safe_mode);
        assert_eq!(state.notice, PendingNotice::SafeMode);
    }

    #[test]
    fn crash_in_safe_mode_revokes_the_last_allowed_widget_and_marks_it() {
        let crash = PreviousSession::Crashed {
            at_unix: 10,
            auto_restarted: true,
        };
        let state = CrashState {
            consecutive_crashes: 3,
            safe_mode: true,
            notice: PendingNotice::SafeMode,
            allowed: vec!["com.example.ok".into(), "com.example.bad".into()],
            ..CrashState::default()
        };
        // 當機的那次工作階段沒有載入任何小工具：先前已穩定的不受牽連
        let untouched = next_state(state.clone(), crash);
        assert_eq!(untouched.allowed.len(), 2);
        assert_eq!(untouched.suspect, None);
        let state = next_state_after(state, crash, &["com.example.bad".to_string()]);
        assert!(state.safe_mode);
        assert_eq!(state.allowed, vec!["com.example.ok".to_string()]);
        assert_eq!(state.suspect.as_deref(), Some("com.example.bad"));
        // 沒有允許任何第三方仍當機：原因不在第三方，嫌疑保持不變
        let state = next_state(
            CrashState {
                allowed: Vec::new(),
                ..state
            },
            crash,
        );
        assert_eq!(state.suspect.as_deref(), Some("com.example.bad"));
        assert_eq!(state.allowed, Vec::<String>::new());
        // 被強制結束與正常結束都不會解除嫌疑
        let state = next_state(state, PreviousSession::Clean);
        assert_eq!(state.suspect.as_deref(), Some("com.example.bad"));
    }

    #[test]
    fn session_end_during_logoff_counts_as_clean() {
        assert_eq!(
            classify_previous_session(Some("100\nended=200\n"), false, 9),
            PreviousSession::Clean
        );
        assert_eq!(
            classify_previous_session(Some("100\nended=200\n"), true, 9),
            PreviousSession::Clean
        );
        // 登出被取消後由 Windows 重新啟動（無回應或寫不出紀錄的當機）：仍是當機
        assert_eq!(
            classify_previous_session(Some("100\nended=200\nresumed=210\n"), true, 9),
            PreviousSession::Crashed {
                at_unix: 9,
                auto_restarted: true
            }
        );
        // 取消後又再次登出
        assert_eq!(
            classify_previous_session(Some("1\nended=2\nresumed=3\nended=4\n"), false, 9),
            PreviousSession::Clean
        );
        // 登出被取消後才當機：仍是當機
        assert_eq!(
            classify_previous_session(Some("100\nended=200\ncrashed=300\n"), false, 9),
            PreviousSession::Crashed {
                at_unix: 300,
                auto_restarted: false
            }
        );
        let dir = temp_dir("ended");
        let _ = begin_at(&dir, false, 100);
        mark_session_ending_at(&dir, 150);
        assert_eq!(begin_at(&dir, false, 200).session, PreviousSession::Clean);
        mark_session_ending_at(&dir, 210);
        mark_session_resumed_at(&dir, 220);
        assert_eq!(
            begin_at(&dir, false, 230).session,
            PreviousSession::EndedUnexpectedly
        );
        // 沒有標記時不建立
        end_clean_at(&dir);
        mark_session_ending_at(&dir, 250);
        assert!(!dir.join(MARKER_FILE).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clean_session_clears_stale_recovered_notice() {
        let state = next_state(
            CrashState::default(),
            PreviousSession::Crashed {
                at_unix: 1,
                auto_restarted: false,
            },
        );
        assert_eq!(state.notice, PendingNotice::Recovered);
        let state = next_state(state, PreviousSession::Clean);
        assert_eq!(state.notice, PendingNotice::None);
    }

    #[test]
    fn state_round_trips_and_tolerates_garbage() {
        let state = CrashState {
            consecutive_crashes: 2,
            last_crash_unix: 1_796_869_800,
            auto_restarted: true,
            safe_mode: true,
            notice: PendingNotice::SafeMode,
            allowed: vec!["com.example.a".into(), "com.example.b".into()],
            suspect: Some("com.example.c".into()),
        };
        assert_eq!(parse_state(&format_state(&state)), state);
        let garbage =
            parse_state("consecutive_crashes=abc\nsafe_mode=yes\n???\nnotice=oops\nallowed=,\n");
        assert_eq!(garbage, CrashState::default());
    }

    #[test]
    fn formats_when_relative_to_local_day() {
        // 2026-12-10 10:30 UTC+8 = 02:30 UTC
        let at = 1_796_869_800;
        assert_eq!(format_when(at, at + 60, 480), "今天 10:30");
        assert_eq!(format_when(at, at + 86_400, 480), "昨天 10:30");
        assert_eq!(format_when(at, at + 3 * 86_400, 480), "12/10 10:30");
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_797), (2026, 12, 10));
    }

    #[test]
    fn notices_and_notifications_match_state() {
        let recovered = CrashState {
            consecutive_crashes: 1,
            last_crash_unix: 1_796_869_800,
            auto_restarted: true,
            safe_mode: false,
            notice: PendingNotice::Recovered,
            allowed: Vec::new(),
            suspect: None,
        };
        assert!(matches!(
            notice_view(&recovered, 1_796_869_900, 480, true),
            Some(ManagerRecoveryNotice::Recovered {
                auto_restarted: true,
                has_reports: true,
                ..
            })
        ));
        // 超過 24 小時的「已重新開啟」提示不再顯示
        assert_eq!(
            notice_view(&recovered, 1_796_869_800 + 2 * 86_400, 480, true),
            None
        );
        let safe = CrashState {
            safe_mode: true,
            consecutive_crashes: 3,
            notice: PendingNotice::SafeMode,
            ..recovered.clone()
        };
        assert_eq!(
            notice_view(&safe, 0, 0, false),
            Some(ManagerRecoveryNotice::SafeMode {
                crashes: 3,
                has_reports: false,
                suspect: None,
            })
        );
        assert_eq!(notice_view(&CrashState::default(), 0, 0, true), None);
        let auto = PreviousSession::Crashed {
            at_unix: 1,
            auto_restarted: true,
        };
        let manual = PreviousSession::Crashed {
            at_unix: 1,
            auto_restarted: false,
        };
        assert_eq!(
            startup_notification(auto, &safe).map(|n| n.0),
            Some("DeskKit 正在安全模式中執行")
        );
        assert_eq!(
            startup_notification(auto, &recovered).map(|n| n.0),
            Some("DeskKit 已自動重新開啟")
        );
        // 使用者自行重新開啟：只顯示卡片，不另外通知
        assert_eq!(startup_notification(manual, &recovered), None);
        assert_eq!(startup_notification(PreviousSession::Clean, &safe), None);
    }

    #[test]
    fn begin_and_end_clean_round_trip_on_disk() {
        let dir = temp_dir("begin");
        // 第一次執行：沒有標記 → 正常
        let first = begin_at(&dir, false, 100);
        assert_eq!(first.session, PreviousSession::Clean);
        assert!(dir.join(MARKER_FILE).exists());
        // 當機處理在標記附加一行，下次啟動判定為當機
        let marker = fs::read_to_string(dir.join(MARKER_FILE)).unwrap_or_default();
        fs::write(dir.join(MARKER_FILE), format!("{marker}crashed=150\n")).ok();
        let second = begin_at(&dir, true, 200);
        assert_eq!(
            second.session,
            PreviousSession::Crashed {
                at_unix: 150,
                auto_restarted: true
            }
        );
        assert_eq!(second.state.consecutive_crashes, 1);
        // 新標記不含上一次的當機行
        let fresh = fs::read_to_string(dir.join(MARKER_FILE)).unwrap_or_default();
        assert!(!fresh.contains("crashed="));
        // 正常結束後再啟動 → 正常，次數歸零、狀態持久化
        end_clean_at(&dir);
        assert!(!dir.join(MARKER_FILE).exists());
        let third = begin_at(&dir, false, 300);
        assert_eq!(third.session, PreviousSession::Clean);
        assert_eq!(third.state.consecutive_crashes, 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
