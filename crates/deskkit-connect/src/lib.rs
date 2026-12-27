//! `DeskKit` 外部資料連結層：股市報價、行事曆訂閱、待辦事項同步與帳號連結。
//!
//! 所有網路存取皆在宿主背景執行緒進行（沙盒內的小工具沒有網路能力），結果以
//! [`LiveUpdate`] 回寫到對應小工具的設定鍵，再由宿主觸發 `on_config_changed`。
//! 小工具以 `deskkit-action://<path>` 宿主動作要求同步，宿主把路徑交給 [`dispatch`]。

pub mod accounts;
pub(crate) mod ai_login;
pub mod calendar;
mod calendar_sys;
mod claude_policies;
pub mod credential_files;
mod drives;
mod folder_watch;
pub mod http;
mod job_object;
mod local_program;
mod local_time;
mod pseudo_console;
mod screen_text;
pub(crate) mod secret_store;
pub mod sign_ins;
pub(crate) mod stocks;
pub mod store;
pub mod sync_gate;
pub(crate) mod todo;
pub mod updates;
mod user_path;

pub use ai_login::last_live_state;
pub use stocks::restore_quotes;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::Sender;

/// 背景連結工作完成後回寫給小工具的一筆即時資料。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveUpdate {
    /// 目標實例鍵（`FP-30`；第一個實例即套件 ID，其餘為 `套件 ID#n`）；送給誰見 [`Self::reaches`]
    pub widget_id: String,
    /// 要寫入的設定鍵（例如 `stocks_live_state`）
    pub key: String,
    /// 線路格式內容
    pub value: String,
}

impl LiveUpdate {
    /// 這筆資料要不要送給這個實例。AI 用量在這台電腦上只有一份：桌面上每一張卡片都要收到，
    /// 不只是要求更新的那一張；其他資料只給要求的實例。
    #[must_use]
    pub fn reaches(&self, package: &str, instance: &str) -> bool {
        self.widget_id == instance
            || (self.key == ai_login::LIVE_KEY && package == ai_login::WIDGET_ID)
    }
}

/// 告訴小工具這次「立即更新」的結果（見 [`deskkit_common::refresh`]）。背景同步也會送出，小工具只在
/// 使用者按了更新、正在等待時理會。
pub fn report_refresh(
    tx: &Sender<LiveUpdate>,
    instance_key: &str,
    outcome: deskkit_common::refresh::Outcome,
) {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let _ = tx.send(LiveUpdate {
        widget_id: instance_key.to_string(),
        key: deskkit_common::refresh::RESULT_KEY.to_string(),
        value: outcome.to_wire(now_ms),
    });
}

/// 單次宿主動作的呼叫情境。
///
/// `widget_id` 與 `host_actions` 必須來自**送出動作的小工具**本身（其已安裝套件的 Manifest），
/// 不得取自動作內容；連結層以它們隔離資料並再次檢查權限。
#[derive(Debug, Clone, Copy)]
pub struct ActionContext<'a> {
    /// 發出動作的小工具**套件** ID（權限、權杖、帳號等以套件為單位的資料使用這個）
    pub widget_id: &'a str,
    /// 發出動作的實例鍵（`FP-30`；第一個實例即套件 ID）：結果以 [`LiveUpdate`] 送回這個實例，
    /// 同步節流也以實例為單位（兩個不同城市或代號的實例互不影響）
    pub instance_key: &'a str,
    /// 該小工具目前的設定值（顯示用的偏好，例如開關；**不得**拿來決定連線目標或身分）
    pub config: &'a BTreeMap<String, String>,
    /// 可拿去連線或當憑證的設定（網址、用戶端 ID、密鑰…），由宿主以
    /// [`deskkit_common::widget_config::connection_settings`] 產生：使用者安裝的套件只含使用者
    /// 在管理中心輸入過的鍵，Manifest 預設值不會出現在這裡
    pub connection_config: &'a BTreeMap<String, String>,
    /// `DeskKit` 本機資料目錄（`%LOCALAPPDATA%\DeskKit`）
    pub data_dir: &'a Path,
    /// 該小工具 Manifest 宣告的 `[permissions].host_actions`
    pub host_actions: &'a [String],
}

impl ActionContext<'_> {
    /// 送出動作的小工具是否宣告了指定的宿主動作權限；未宣告時記錄並回傳 `false`。
    #[must_use]
    pub fn permits(&self, permission: &str) -> bool {
        let granted = self.host_actions.iter().any(|p| p == permission);
        if !granted {
            tracing::warn!(
                widget_id = self.widget_id,
                permission,
                "連結層拒絕未授權的宿主動作"
            );
        }
        granted
    }
}

/// 目前本機時間相對 UTC 的偏移（分鐘，東正西負；已含日光節約時間）。
#[must_use]
pub fn local_utc_offset_minutes() -> i32 {
    local_time::utc_offset_minutes()
}

/// 接下來 60 天內的下一次時差變動（日光節約開始或結束）：`(發生的時間 UNIX ms, 之後的偏移分鐘)`。
#[must_use]
pub fn next_utc_offset_change(now_ms: u64) -> Option<(u64, i32)> {
    local_time::next_change(now_ms, local_time::offset_at)
}

/// 嘗試把宿主動作路徑交給連結層處理。
///
/// 回傳 `true` 表示此路徑屬於連結層且已受理（工作於背景執行緒進行，不阻塞 UI）。
#[must_use]
pub fn dispatch(action_path: &str, ctx: &ActionContext<'_>, tx: &Sender<LiveUpdate>) -> bool {
    stocks::handle(action_path, ctx, tx)
        || calendar::handle(action_path, ctx, tx)
        || todo::handle(action_path, ctx, tx)
        || dispatch_ai(action_path, ctx, tx, false)
}

/// AI 用量動作；受理時讓 [`accounts`] 知道是哪個帳號正在登入。
///
/// `notice_accepted`：使用者剛剛看過登入前的說明並選擇繼續。小工具的動作（[`dispatch`]）一律是 `false`。
fn dispatch_ai(
    action_path: &str,
    ctx: &ActionContext<'_>,
    tx: &Sender<LiveUpdate>,
    notice_accepted: bool,
) -> bool {
    let handled = run_ai(action_path, ctx, tx, notice_accepted);
    // 卡片上的登入不能因為正在更新或有放棄的登入就沒有反應
    if handled == ai_login::Handled::Busy
        && let Some(account) = accounts::sign_in_target(action_path)
    {
        let path = action_path.to_string();
        accounts::queue_sign_in(account, path, ctx, tx, notice_accepted);
    }
    handled != ai_login::Handled::NotMine
}

/// 同 [`dispatch_ai`]，回傳實際的處理結果（例如因為忙碌而沒有開始）。
fn run_ai(
    action_path: &str,
    ctx: &ActionContext<'_>,
    tx: &Sender<LiveUpdate>,
    notice_accepted: bool,
) -> ai_login::Handled {
    accounts::before_ai_dispatch(action_path, ctx.data_dir);
    let handled = ai_login::handle(action_path, ctx, tx, notice_accepted);
    if handled == ai_login::Handled::Started {
        accounts::after_ai_dispatch();
    }
    handled
}

/// 以具名背景執行緒執行連結工作；建立失敗時僅記錄，不影響宿主。
pub(crate) fn spawn_job(name: &str, job: impl FnOnce() + Send + 'static) {
    let _ = try_spawn_job(name, job);
}

/// 同 [`spawn_job`]，另外回傳執行緒有沒有建立。
pub(crate) fn try_spawn_job(name: &str, job: impl FnOnce() + Send + 'static) -> bool {
    let started = std::thread::Builder::new()
        .name(format!("deskkit-connect-{name}"))
        .spawn(job);
    if let Err(err) = &started {
        tracing::warn!(error = %err, "連結層背景執行緒建立失敗");
    }
    started.is_ok()
}
