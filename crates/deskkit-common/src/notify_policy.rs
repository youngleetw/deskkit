//! 小工具通知（`FP-34`）的純規則：內容清理、頻率上限、宿主保存的排程與持久化格式。
//!
//! - [`Notification::sanitized`]：移除控制字元、雙向文字格式字元、零寬字元與標籤字元，限制長度，
//!   空標題視為無效；
//! - [`NotifyLimiter`]：以**套件 ID**（不是實例）計算的頻率上限——連發 3 則、每 5 分鐘回補 1 則、
//!   24 小時內最多 96 則，全部小工具合計每分鐘最多 6 則；60 秒內相同標題與內文的通知只送一次
//!   （`time-sensitive` 只免除這一條，不繞過任何上限）。回補與每日上限以最快的番茄鐘
//!   （專注 10 分鐘、休息 5 分鐘，平均每 7.5 分鐘一則）連續使用一整天都不會被擋為準；
//! - [`ScheduleChangeBudget`]：排程**變更**的額度（連續 20 次、每 15 秒回補 1 次），
//!   擋住每次喚醒都重新排程的小工具；內容沒變的重複排程與取消不計額度；
//! - [`NotifySchedule`]：以 `(實例鍵, id)` 為鍵的排程（同鍵覆寫、每個實例最多 8 個），
//!   由宿主保存與送出，小工具不必保持載入；
//! - [`NotifyStore`]：`notifications.json` 的內容（全域開關、各小工具開關與排程）。
//!   版本較新或部分欄位損壞時保留讀得懂的開關；完全讀不懂時全域開關視為**關閉**，
//!   不讓使用者關掉的通知因檔案損壞而重新開啟。
//!
//! 鬧鐘（manifest `[notifications] style = "alarm"`）另有規則：不受連發限制（[`NotifyLimiter::admit_alarm`]）、
//! 晚了也全部響、每一次的結果（[`NotifyEvent`]）都記下來交給小工具。
//!
//! 這裡不碰時鐘、檔案或 Win32：時間一律由呼叫端傳入（UNIX ms），可直接單元測試。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, VecDeque};

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[cfg(not(target_arch = "wasm32"))]
use crate::widget_config::ConfigSecretCipher;

/// 標題最多字數（Unicode 純量值）。
pub const MAX_TITLE_CHARS: usize = 64;
/// 內文最多字數（Unicode 純量值）。
pub const MAX_BODY_CHARS: usize = 200;
/// 排程 id 最長位元組數（只接受 ASCII 可見字元）。
pub const MAX_ID_LEN: usize = 64;
/// 未指定逾時時間時，逾時多久後不再補發（秒）。
pub const DEFAULT_EXPIRES_SECS: u32 = 900;
/// 小工具可指定的逾時上限（秒，7 天）。
pub const MAX_EXPIRES_SECS: u32 = 7 * 86_400;
/// 每個實例最多同時保留的排程數。
pub const MAX_PENDING_PER_INSTANCE: usize = 8;
/// 排程最遠可以排在多久之後（400 天：每年重複的日子一定排得進去）。
pub const MAX_SCHEDULE_AHEAD_MS: u64 = 400 * 86_400_000;
/// 晚了超過這段時間才送出的排程（睡眠、關機後補發）視為「補發」：同一個小工具只補發最新的一則。
pub const LATE_GRACE_MS: u64 = 60_000;

/// 帶有這個開頭的排程 id 由同一個小工具的所有副本共用：最早到期的那一則送出後，
/// 其他副本的同一則不再送出（例如兩張行事曆卡片提醒同一場會議）。
pub const SHARED_ID_PREFIX: &str = "shared:";
/// 記住送出過的共用 id 多久。
const SHARED_MEMORY_MS: u64 = 3 * DAY_MS;

/// 每個小工具連發上限。
pub const BURST: u32 = 3;
/// 回補一則所需的時間（最快的番茄鐘平均每 7.5 分鐘一則，需低於這個速度才不會被擋）。
pub const REFILL_MS: u64 = 5 * 60_000;
/// 每個小工具 24 小時內的上限（最快的番茄鐘連續 12 小時約 82 則）。
pub const DAILY_CAP: usize = 96;
/// 每個小工具連續變更排程的上限。
pub const SCHEDULE_CHANGE_BURST: u32 = 20;
/// 回補一次排程變更所需的時間。
pub const SCHEDULE_CHANGE_REFILL_MS: u64 = 15_000;
/// 全部小工具合計每分鐘的上限。
pub const GLOBAL_PER_MINUTE: usize = 6;
/// 共用的提醒超出頻率上限時，多久後再試一次。
pub const RETRY_MS: u64 = 60_000;
/// 相同標題與內文不重複送出的時間。
pub const DEDUPE_MS: u64 = 60_000;

/// 鬧鐘的通知最多響多久（毫秒）：沒有人理會就由宿主收掉。
pub const ALARM_RING_MS: u64 = 5 * 60_000;
/// 每個實例保留最近幾筆通知結果。
pub const MAX_NOTIFY_EVENTS: usize = 8;
/// 宿主把通知結果附在設定字串後面的鍵名（只給 `[notifications] style = "alarm"` 的小工具）。
pub const NOTIFY_EVENTS_CONFIG_KEY: &str = "notify_events";

const DAY_MS: u64 = 86_400_000;
const MINUTE_MS: u64 = 60_000;

/// 緊急程度（對應 WIT `notifications.urgency`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Urgency {
    /// 只進通知中心、不跳出橫幅、無音效
    Passive,
    /// 跳出橫幅並播放預設音效
    #[default]
    Normal,
    /// 同 [`Self::Normal`]；只免除 60 秒內不重複的規則
    TimeSensitive,
}

/// 使用者點擊通知時宿主要做的事（對應 WIT `notifications.click-action`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClickAction {
    /// 關閉通知
    #[default]
    None,
    /// 顯示這個小工具（堆疊中換到它並輕輕提示）
    RevealWidget,
    /// 在管理中心開啟這個小工具的設定
    OpenSettings,
}

/// 一則通知（對應 WIT `notifications.notification`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    /// 標題
    pub title: String,
    /// 內文
    #[serde(default)]
    pub body: String,
    /// 緊急程度
    #[serde(default)]
    pub urgency: Urgency,
    /// 點擊後的動作
    #[serde(default)]
    pub on_click: ClickAction,
    /// 逾時多久後不再補發（秒）；`None` = [`DEFAULT_EXPIRES_SECS`]
    #[serde(default)]
    pub expires_after_secs: Option<u32>,
}

/// 通知被拒絕的原因（對應 WIT `notifications.notify-error`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum NotifyError {
    /// 未宣告 `notifications` 權限
    #[error("notifications permission denied")]
    PermissionDenied,
    /// 內容無效（空標題、id 格式錯誤、排程時間太遠）
    #[error("invalid notification")]
    Invalid,
    /// 超出頻率上限
    #[error("notification rate limit exceeded")]
    RateLimited,
    /// 這個實例的排程已達上限
    #[error("too many scheduled notifications for this widget")]
    QuotaExceeded,
}

/// 是否為要移除的字元：控制字元、會改變文字方向的雙向格式字元（含 U+061C 阿拉伯字母標記）、
/// 零寬字元（U+200B–U+200F、U+2060、U+FEFF）與標籤字元（U+E0000–U+E007F）。
/// 這些字元看不見，可用來偽造內容或讓相同的文字躲過重複檢查。
pub(crate) fn is_stripped(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
                | '\u{E0000}'..='\u{E007F}'
        )
}

/// 移除控制字元、合併空白、去除前後空白，並截到 `max_chars` 字（截斷時最後一字為「…」）。
#[must_use]
pub fn sanitize_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars * 4));
    let mut pending_space = false;
    for c in raw.chars() {
        if c.is_whitespace() {
            // 換行與 Tab 換成一個空白，字不會黏在一起
            pending_space = !out.is_empty();
            continue;
        }
        if is_stripped(c) {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(c);
    }
    if out.chars().count() <= max_chars {
        return out;
    }
    let mut cut: String = out.chars().take(max_chars.saturating_sub(1)).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    cut
}

/// 排程 id：1 到 [`MAX_ID_LEN`] 個 ASCII 可見字元。
///
/// # Errors
/// 格式不符時回傳 [`NotifyError::Invalid`]。
pub fn validate_notification_id(id: &str) -> Result<(), NotifyError> {
    if id.is_empty() || id.len() > MAX_ID_LEN || !id.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(NotifyError::Invalid);
    }
    Ok(())
}

impl Notification {
    /// 清理後的通知：標題與內文移除控制字元並限制長度、逾時時間夾在上限內。
    ///
    /// # Errors
    /// 清理後標題為空時回傳 [`NotifyError::Invalid`]。
    pub fn sanitized(self) -> Result<Self, NotifyError> {
        let title = sanitize_text(&self.title, MAX_TITLE_CHARS);
        if title.is_empty() {
            return Err(NotifyError::Invalid);
        }
        Ok(Self {
            title,
            body: sanitize_text(&self.body, MAX_BODY_CHARS),
            urgency: self.urgency,
            on_click: self.on_click,
            expires_after_secs: self.expires_after_secs.map(|s| s.min(MAX_EXPIRES_SECS)),
        })
    }

    /// 逾時時間（毫秒）。
    #[must_use]
    pub fn expires_ms(&self) -> u64 {
        u64::from(
            self.expires_after_secs
                .unwrap_or(DEFAULT_EXPIRES_SECS)
                .min(MAX_EXPIRES_SECS),
        ) * 1_000
    }
}

/// 一則鬧鐘通知的結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotifyOutcome {
    /// 準時顯示
    Fired,
    /// 晚了才顯示（睡眠醒來、剛啟動）
    Late,
    /// 沒有顯示：逾時、被上限擋下，或通知被關閉
    Dropped,
    /// 使用者按了稍後提醒（時間為下一次響的時間）
    Snoozed,
    /// 使用者關閉了它
    Dismissed,
    /// 響了 [`ALARM_RING_MS`] 都沒有人理會，或程式在響的時候結束
    Unanswered,
    /// 正在玩全螢幕遊戲：沒有響，之後也不補響
    InGame,
}

impl NotifyOutcome {
    const ALL: [(Self, &'static str); 7] = [
        (Self::Fired, "fired"),
        (Self::Late, "late"),
        (Self::Dropped, "dropped"),
        (Self::Snoozed, "snoozed"),
        (Self::Dismissed, "dismissed"),
        (Self::Unanswered, "unanswered"),
        (Self::InGame, "in-game"),
    ];

    /// 這個結果之後不會再有同一次響鈴的其他結果。
    #[must_use]
    pub const fn is_final(self) -> bool {
        !matches!(self, Self::Fired | Self::Late)
    }
}

/// 宿主回報給小工具的一筆通知結果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyEvent {
    /// 遞增的序號；小工具記住處理到哪一號，重複送來的不再處理
    pub seq: u64,
    /// 排程 id
    pub id: String,
    /// 結果
    pub outcome: NotifyOutcome,
    /// 原訂的時間（UNIX ms）；[`NotifyOutcome::Snoozed`] 為下一次響的時間
    pub at_ms: u64,
}

/// 通知結果的設定值：`序號;排程 id;結果;時間`，以 `|` 分隔，舊的在前。
#[must_use]
pub fn events_to_wire(events: &[NotifyEvent]) -> String {
    let row = |e: &NotifyEvent| {
        let name = NotifyOutcome::ALL
            .into_iter()
            .find(|(outcome, _)| *outcome == e.outcome)
            .map_or("", |(_, name)| name);
        format!("{};{};{name};{}", e.seq, e.id, e.at_ms)
    };
    events.iter().map(row).collect::<Vec<_>>().join("|")
}

/// 解析 [`events_to_wire`] 的內容；讀不懂的項目略過。
#[must_use]
pub fn parse_events(wire: &str) -> Vec<NotifyEvent> {
    let one = |row: &str| {
        let mut fields = row.trim().split(';');
        let seq = fields.next()?.parse().ok()?;
        let id = fields.next().filter(|id| !id.is_empty())?.to_string();
        let name = fields.next()?;
        let (outcome, _) = NotifyOutcome::ALL.into_iter().find(|(_, n)| *n == name)?;
        let at_ms = fields.next()?.parse().ok()?;
        fields.next().is_none().then_some(NotifyEvent {
            seq,
            id,
            outcome,
            at_ms,
        })
    };
    wire.split('|').filter_map(one).collect()
}

/// 頻率檢查的結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admit {
    /// 送出（已計入額度）
    Deliver,
    /// 60 秒內送過相同內容：不送、不計額度、也不算錯誤
    Duplicate,
}

/// 單一小工具（套件）的額度狀態。
#[derive(Debug, Clone, Default)]
struct WidgetBudget {
    tokens: u32,
    refill_anchor_ms: u64,
    /// 24 小時內送出的時間
    sent: VecDeque<u64>,
    /// 最近送出的 (標題, 內文, 時間)
    recent: VecDeque<(String, String, u64)>,
}

impl WidgetBudget {
    fn fresh(now_ms: u64) -> Self {
        Self {
            tokens: BURST,
            refill_anchor_ms: now_ms,
            sent: VecDeque::new(),
            recent: VecDeque::new(),
        }
    }

    fn refill(&mut self, now_ms: u64) {
        if now_ms < self.refill_anchor_ms {
            // 時鐘往回調：從現在重新起算，不因此多給額度
            self.refill_anchor_ms = now_ms;
            return;
        }
        let gained = (now_ms - self.refill_anchor_ms) / REFILL_MS;
        if gained == 0 {
            return;
        }
        let tokens = u64::from(self.tokens).saturating_add(gained);
        self.tokens = u32::try_from(tokens.min(u64::from(BURST))).unwrap_or(BURST);
        self.refill_anchor_ms = if self.tokens >= BURST {
            now_ms
        } else {
            self.refill_anchor_ms + gained * REFILL_MS
        };
    }

    fn prune(&mut self, now_ms: u64) {
        self.sent.retain(|&t| t <= now_ms && now_ms - t < DAY_MS);
        self.recent
            .retain(|&(_, _, t)| t <= now_ms && now_ms - t < DEDUPE_MS);
    }
}

/// 通知頻率上限（見模組說明）；以套件 ID 為鍵，同一小工具的所有實例共用額度。
#[derive(Debug, Clone, Default)]
pub struct NotifyLimiter {
    per_widget: BTreeMap<String, WidgetBudget>,
    global: VecDeque<u64>,
    /// 鬧鐘另外計算：每個套件 24 小時內響過的時間
    alarms: BTreeMap<String, VecDeque<u64>>,
}

impl NotifyLimiter {
    /// 檢查並記帳一則鬧鐘：不受連發與回補限制，也不和其他小工具的通知搶額度；只保留每天
    /// [`DAILY_CAP`] 則、每分鐘 [`GLOBAL_PER_MINUTE`] 則的上限，擋住失控的重複排程。
    ///
    /// # Errors
    /// 超出上限時回傳 [`NotifyError::RateLimited`]（不記帳）。
    pub fn admit_alarm(&mut self, widget_id: &str, now_ms: u64) -> Result<(), NotifyError> {
        let sent = self.alarms.entry(widget_id.to_string()).or_default();
        sent.retain(|&t| t <= now_ms && now_ms - t < DAY_MS);
        let last_minute = sent.iter().filter(|&&t| now_ms - t < MINUTE_MS).count();
        if sent.len() >= DAILY_CAP || last_minute >= GLOBAL_PER_MINUTE {
            return Err(NotifyError::RateLimited);
        }
        sent.push_back(now_ms);
        Ok(())
    }

    /// 檢查並（通過時）記帳一則通知。
    ///
    /// # Errors
    /// 超出任何一項上限時回傳 [`NotifyError::RateLimited`]（不記帳）。
    pub fn admit(
        &mut self,
        widget_id: &str,
        n: &Notification,
        now_ms: u64,
    ) -> Result<Admit, NotifyError> {
        self.global
            .retain(|&t| t <= now_ms && now_ms - t < MINUTE_MS);
        let budget = self
            .per_widget
            .entry(widget_id.to_string())
            .or_insert_with(|| WidgetBudget::fresh(now_ms));
        budget.prune(now_ms);
        budget.refill(now_ms);
        if n.urgency != Urgency::TimeSensitive
            && budget
                .recent
                .iter()
                .any(|(t, b, _)| *t == n.title && *b == n.body)
        {
            return Ok(Admit::Duplicate);
        }
        if self.global.len() >= GLOBAL_PER_MINUTE
            || budget.sent.len() >= DAILY_CAP
            || budget.tokens == 0
        {
            return Err(NotifyError::RateLimited);
        }
        budget.tokens -= 1;
        budget.sent.push_back(now_ms);
        budget
            .recent
            .push_back((n.title.clone(), n.body.clone(), now_ms));
        self.global.push_back(now_ms);
        Ok(Admit::Deliver)
    }
}

/// 排程變更的額度（見模組說明）；以套件 ID 為鍵。
#[derive(Debug, Clone, Default)]
pub struct ScheduleChangeBudget {
    /// 套件 ID → (剩餘次數, 回補起算時間)
    per_widget: BTreeMap<String, (u32, u64)>,
}

impl ScheduleChangeBudget {
    /// 扣一次變更額度；用完時回傳 `false`（不扣）。
    pub fn try_charge(&mut self, widget_id: &str, now_ms: u64) -> bool {
        let (tokens, anchor) = self
            .per_widget
            .entry(widget_id.to_string())
            .or_insert((SCHEDULE_CHANGE_BURST, now_ms));
        if now_ms < *anchor {
            // 時鐘往回調：從現在重新起算，不因此多給額度
            *anchor = now_ms;
        }
        let gained = (now_ms - *anchor) / SCHEDULE_CHANGE_REFILL_MS;
        if gained > 0 {
            let refilled = u64::from(*tokens).saturating_add(gained);
            *tokens = u32::try_from(refilled.min(u64::from(SCHEDULE_CHANGE_BURST)))
                .unwrap_or(SCHEDULE_CHANGE_BURST);
            *anchor = if *tokens >= SCHEDULE_CHANGE_BURST {
                now_ms
            } else {
                *anchor + gained * SCHEDULE_CHANGE_REFILL_MS
            };
        }
        if *tokens == 0 {
            return false;
        }
        *tokens -= 1;
        true
    }
}

/// 一個由宿主保存的排程。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledNotification {
    /// 排程的實例鍵（第一個實例即套件 ID，其餘為 `套件 ID#n`）
    pub instance_key: String,
    /// 小工具給的 id（同一實例內唯一）
    pub id: String,
    /// 送出時間（UNIX ms）
    pub at_ms: u64,
    /// 通知內容（已清理）
    pub notification: Notification,
    /// 以鬧鐘的方式響（manifest `[notifications] style = "alarm"`）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alarm: bool,
    /// 檔案裡加密的標題與內文（見 [`NotifyStore::sealed`]）；記憶體中一律為 `None`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<String>,
}

impl ScheduledNotification {
    /// 是否由同一小工具的所有副本共用、只送一次（見 [`SHARED_ID_PREFIX`]）。
    #[must_use]
    pub fn is_shared(&self) -> bool {
        !self.alarm && self.id.starts_with(SHARED_ID_PREFIX)
    }

    /// 晚一點再試（超出頻率上限時）；過期的時間不變，到時已經沒有意義的回傳 `None`。
    #[must_use]
    pub fn postponed(mut self, now_ms: u64) -> Option<Self> {
        let deadline = self.at_ms.saturating_add(self.notification.expires_ms());
        self.at_ms = now_ms.saturating_add(RETRY_MS);
        let left = deadline.checked_sub(self.at_ms)? / 1_000;
        self.notification.expires_after_secs = Some(u32::try_from(left).ok()?);
        (left > 0).then_some(self)
    }

    /// 所屬的套件 ID。
    #[must_use]
    pub fn widget_id(&self) -> &str {
        crate::package_of(&self.instance_key)
    }

    /// 所有副本共用的鍵；不是共用 id 時為 `None`。
    fn shared_key(&self) -> Option<String> {
        self.is_shared()
            .then(|| format!("{}|{}", self.widget_id(), self.id))
    }
}

/// [`NotifySchedule::take_due`] 的結果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DueNotifications {
    /// 要送出的排程
    pub fire: Vec<ScheduledNotification>,
    /// 逾時太久、不再補發的數量（鬧鐘另外列在 `missed`）
    pub expired: usize,
    /// 逾時太久、沒有響的鬧鐘（要回報給小工具）
    pub missed: Vec<ScheduledNotification>,
    /// 同一小工具有多則補發時，只留最新一則而略過的數量
    pub coalesced: usize,
}

/// 宿主保存的通知排程（見模組說明）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NotifySchedule {
    entries: Vec<ScheduledNotification>,
}

impl NotifySchedule {
    /// 從保存的項目建立（丟掉格式不符與重複的項目，並套用每個實例的上限）。
    #[must_use]
    pub fn from_entries(entries: Vec<ScheduledNotification>) -> Self {
        let mut schedule = Self::default();
        for entry in entries {
            let valid = validate_notification_id(&entry.id).is_ok()
                && crate::InstanceKey::parse(&entry.instance_key).is_some();
            let Ok(notification) = entry.notification.sanitized() else {
                continue;
            };
            if valid {
                let _ = schedule.upsert(
                    ScheduledNotification {
                        notification,
                        ..entry
                    },
                    0,
                );
            }
        }
        schedule
    }

    /// 全部排程（依加入順序）。
    #[must_use]
    pub fn entries(&self) -> &[ScheduledNotification] {
        &self.entries
    }

    /// 是否沒有任何排程。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 是否已有一模一樣的排程（重複排程不必變更、也不必寫檔）。
    #[must_use]
    pub fn contains(&self, entry: &ScheduledNotification) -> bool {
        self.entries.iter().any(|e| e == entry)
    }

    /// 加入或覆寫（同實例同 id）一個排程。`now_ms` 為 0 時不檢查時間（從檔案載入）。
    ///
    /// # Errors
    /// id 無效或排得太遠時回傳 [`NotifyError::Invalid`]；這個實例已有
    /// [`MAX_PENDING_PER_INSTANCE`] 個其他排程時回傳 [`NotifyError::QuotaExceeded`]。
    pub fn upsert(&mut self, entry: ScheduledNotification, now_ms: u64) -> Result<(), NotifyError> {
        validate_notification_id(&entry.id)?;
        if now_ms != 0 && entry.at_ms > now_ms.saturating_add(MAX_SCHEDULE_AHEAD_MS) {
            return Err(NotifyError::Invalid);
        }
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|e| e.instance_key == entry.instance_key && e.id == entry.id)
        {
            *existing = entry;
            return Ok(());
        }
        let pending = self
            .entries
            .iter()
            .filter(|e| e.instance_key == entry.instance_key)
            .count();
        if pending >= MAX_PENDING_PER_INSTANCE {
            return Err(NotifyError::QuotaExceeded);
        }
        self.entries.push(entry);
        Ok(())
    }

    /// 放回一個剛送出的排程（稍後提醒）：不受數量上限影響，排在最前面，重新載入時也先保留它。
    pub fn put_back(&mut self, entry: ScheduledNotification) {
        self.cancel(&entry.instance_key, &entry.id);
        self.entries.insert(0, entry);
    }

    /// 取消一個排程；回傳是否真的有取消。
    pub fn cancel(&mut self, instance_key: &str, id: &str) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|e| !(e.instance_key == instance_key && e.id == id));
        self.entries.len() != before
    }

    /// 取消一個實例的全部排程；回傳取消的數量。
    pub fn cancel_instance(&mut self, instance_key: &str) -> usize {
        let before = self.entries.len();
        self.entries.retain(|e| e.instance_key != instance_key);
        before - self.entries.len()
    }

    /// 取消一個套件所有實例的全部排程（解除安裝、更新後不再要求通知權限）；回傳取消的數量。
    pub fn cancel_widget(&mut self, widget_id: &str) -> usize {
        let before = self.entries.len();
        self.entries.retain(|e| e.widget_id() != widget_id);
        before - self.entries.len()
    }

    /// 只保留 `keep(實例鍵)` 為 `true` 的排程；回傳移除的數量。
    pub fn retain_instances(&mut self, keep: impl Fn(&str) -> bool) -> usize {
        let before = self.entries.len();
        self.entries.retain(|e| keep(&e.instance_key));
        before - self.entries.len()
    }

    /// 最早的到期時間。
    #[must_use]
    pub fn next_due_ms(&self) -> Option<u64> {
        self.entries.iter().map(|e| e.at_ms).min()
    }

    /// 取出已到期的排程：逾時太久的丟掉；晚了超過 [`LATE_GRACE_MS`] 的補發，同一小工具只留最新一則
    /// （睡眠醒來或重新啟動時不連發一串）。準時到期的、鬧鐘與共用的提醒（由宿主合成一則）照常全部送出。
    pub fn take_due(&mut self, now_ms: u64) -> DueNotifications {
        let mut due = DueNotifications::default();
        let mut late: Vec<ScheduledNotification> = Vec::new();
        let mut i = 0;
        while i < self.entries.len() {
            if self.entries[i].at_ms > now_ms {
                i += 1;
                continue;
            }
            let entry = self.entries.remove(i);
            let lateness = now_ms - entry.at_ms;
            if lateness > entry.notification.expires_ms() {
                if entry.alarm {
                    due.missed.push(entry);
                } else {
                    due.expired += 1;
                }
            } else if lateness > LATE_GRACE_MS && !entry.alarm && !entry.is_shared() {
                late.push(entry);
            } else {
                due.fire.push(entry);
            }
        }
        // 每個小工具只補發最晚到期（最接近現在）的一則
        late.sort_by_key(|a| std::cmp::Reverse(a.at_ms));
        for entry in late {
            let widget = entry.widget_id().to_string();
            if due
                .fire
                .iter()
                .any(|f| !f.alarm && !f.is_shared() && f.widget_id() == widget)
            {
                due.coalesced += 1;
            } else {
                due.fire.push(entry);
            }
        }
        due.fire.sort_by_key(|e| e.at_ms);
        due
    }
}

/// 目前的 `notifications.json` 格式版本。
pub const NOTIFY_STORE_VERSION: u32 = 1;

/// `notifications.json` 的內容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyStore {
    /// 格式版本
    pub version: u32,
    /// 「允許小工具傳送通知」
    pub global_enabled: bool,
    /// 各小工具（套件 ID）的開關；沒有列出的視為開啟
    #[serde(default)]
    pub per_widget: BTreeMap<String, bool>,
    /// 尚未送出的排程
    #[serde(default)]
    pub scheduled: Vec<ScheduledNotification>,
    /// 各實例最近的鬧鐘結果（舊的在前，最多 [`MAX_NOTIFY_EVENTS`] 筆）
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub events: BTreeMap<String, Vec<NotifyEvent>>,
    /// 已送出的共用排程（`套件 ID|id` → 送出時間；見 [`SHARED_ID_PREFIX`]）
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shared_sent: BTreeMap<String, u64>,
    /// 這次放電已經通知過低電量的裝置，舊的在前
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub low_battery: Vec<String>,
}

impl Default for NotifyStore {
    fn default() -> Self {
        Self {
            version: NOTIFY_STORE_VERSION,
            global_enabled: true,
            per_widget: BTreeMap::new(),
            scheduled: Vec::new(),
            events: BTreeMap::new(),
            shared_sent: BTreeMap::new(),
            low_battery: Vec::new(),
        }
    }
}

/// [`NotifyStore::load_json`] 讀到的檔案狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreLoad {
    /// 完整讀取
    Intact,
    /// 版本較新或部分欄位損壞：保留讀得懂的開關，排程丟掉
    Recovered,
    /// 完全讀不懂：全域開關視為關閉
    Corrupt,
}

impl NotifyStore {
    /// 同一個小工具的其他副本是否已經送過這一則（不是共用 id 時一律為 `false`）。
    #[must_use]
    pub fn already_sent(&self, entry: &ScheduledNotification) -> bool {
        entry
            .shared_key()
            .is_some_and(|key| self.shared_sent.contains_key(&key))
    }

    /// 記下送出的共用排程；太久以前的一併清掉。
    pub fn mark_sent(&mut self, entry: &ScheduledNotification, now_ms: u64) {
        self.shared_sent
            .retain(|_, at| now_ms.abs_diff(*at) < SHARED_MEMORY_MS);
        if let Some(key) = entry.shared_key() {
            self.shared_sent.insert(key, now_ms);
        }
    }

    /// 記下一筆結果。序號以時間為底、一定比上一筆大：檔案遺失後重新起算，小工具仍認得是新的。
    pub fn record(
        &mut self,
        instance_key: &str,
        id: &str,
        outcome: NotifyOutcome,
        at_ms: u64,
        now_ms: u64,
    ) {
        let events = self.events.entry(instance_key.to_string()).or_default();
        let seq = events.last().map_or(now_ms, |e| now_ms.max(e.seq + 1));
        events.push(NotifyEvent {
            seq,
            id: id.to_string(),
            outcome,
            at_ms,
        });
        let excess = events.len().saturating_sub(MAX_NOTIFY_EVENTS);
        events.drain(..excess);
    }

    /// 程式在鬧鐘響的時候被結束（沒有來得及記下結果）：補記為沒有回應。回傳有補記的實例鍵。
    pub fn close_interrupted(&mut self, now_ms: u64) -> Vec<String> {
        let mut open = Vec::new();
        for (key, events) in &self.events {
            for (i, e) in events.iter().enumerate() {
                let answered = events[i + 1..].iter().any(|later| later.id == e.id);
                if !e.outcome.is_final() && !answered {
                    open.push((key.clone(), e.id.clone(), e.at_ms));
                }
            }
        }
        for (key, id, at_ms) in &open {
            self.record(key, id, NotifyOutcome::Unanswered, *at_ms, now_ms);
        }
        let mut keys: Vec<String> = open.into_iter().map(|(key, ..)| key).collect();
        keys.dedup();
        keys
    }

    /// 解析檔案內容（見 [`Self::load_json`]）。
    #[must_use]
    pub fn from_json(raw: &str) -> Self {
        Self::load_json(raw).0
    }

    /// 解析檔案內容，並回報檔案是否完整。
    ///
    /// - 完整且版本不比目前新：原樣讀取；
    /// - 版本較新或部分欄位損壞：保留讀得懂的全域與各小工具開關（讀不到全域開關時視為關閉），排程丟掉；
    /// - 完全讀不懂：全域開關視為關閉（不因檔案損壞而重新開啟使用者關掉的通知）。
    ///
    /// 不是 [`StoreLoad::Intact`] 時，呼叫端應先備份原檔再覆寫。
    #[must_use]
    pub fn load_json(raw: &str) -> (Self, StoreLoad) {
        if let Ok(store) = serde_json::from_str::<Self>(raw) {
            if store.version <= NOTIFY_STORE_VERSION {
                return (store, StoreLoad::Intact);
            }
        }
        let closed = Self {
            global_enabled: false,
            ..Self::default()
        };
        let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(raw)
        else {
            return (closed, StoreLoad::Corrupt);
        };
        let per_widget = map
            .get("per_widget")
            .and_then(serde_json::Value::as_object)
            .map(|widgets| {
                widgets
                    .iter()
                    .filter_map(|(id, on)| on.as_bool().map(|on| (id.clone(), on)))
                    .collect()
            })
            .unwrap_or_default();
        let store = Self {
            global_enabled: map
                .get("global_enabled")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            per_widget,
            ..closed
        };
        (store, StoreLoad::Recovered)
    }

    /// 要寫入檔案的版本：排程的標題與內文（行程名稱、地點、鬧鐘標籤）改以 `cipher` 加密保存，
    /// 時間、id 與開關維持可讀。無法加密時不寫出文字。
    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub fn sealed(&self, cipher: &dyn ConfigSecretCipher) -> Self {
        let mut store = self.clone();
        for entry in &mut store.scheduled {
            let n = &mut entry.notification;
            // 清理過的文字不含換行
            let text = format!("{}\n{}", n.title, n.body);
            entry.sealed = cipher.protect(&text).ok();
            n.title.clear();
            n.body.clear();
        }
        store
    }

    /// 還原 [`Self::sealed`] 的文字；解不開時以 `fallback` 為標題照樣提醒。回傳檔案裡是否有未加密的文字
    /// （舊版寫的，呼叫端應寫回）。
    #[cfg(not(target_arch = "wasm32"))]
    pub fn unseal(&mut self, cipher: &dyn ConfigSecretCipher, fallback: &str) -> bool {
        let mut plain = false;
        for entry in &mut self.scheduled {
            let n = &mut entry.notification;
            let sealed = entry.sealed.take();
            if !n.title.is_empty() {
                plain = true;
                continue;
            }
            let text = sealed.and_then(|s| cipher.unprotect(&s));
            let (title, body) = text
                .as_deref()
                .and_then(|t| t.split_once('\n'))
                .unwrap_or((fallback, ""));
            n.title = title.to_string();
            n.body = body.to_string();
        }
        plain
    }

    /// 序列化為檔案內容。
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// 某個小工具（套件 ID）是否允許通知（不含全域開關）。
    #[must_use]
    pub fn widget_enabled(&self, widget_id: &str) -> bool {
        self.per_widget.get(widget_id).copied().unwrap_or(true)
    }

    /// 全域與該小工具的開關都開啟。
    #[must_use]
    pub fn allows(&self, widget_id: &str) -> bool {
        self.global_enabled && self.widget_enabled(widget_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(title: &str) -> Notification {
        Notification {
            title: title.to_string(),
            body: "body".to_string(),
            urgency: Urgency::Normal,
            on_click: ClickAction::None,
            expires_after_secs: None,
        }
    }

    fn scheduled(key: &str, id: &str, at_ms: u64) -> ScheduledNotification {
        ScheduledNotification {
            instance_key: key.to_string(),
            id: id.to_string(),
            at_ms,
            notification: note(id),
            alarm: false,
            sealed: None,
        }
    }

    fn alarm(id: &str, at_ms: u64) -> ScheduledNotification {
        let mut entry = scheduled("com.deskkit.alarm", id, at_ms);
        entry.notification.expires_after_secs = Some(300);
        entry.alarm = true;
        entry
    }

    #[test]
    fn alarms_are_never_held_back_by_the_burst_limit() {
        let mut l = NotifyLimiter::default();
        // 其他小工具已經用完這一分鐘的額度
        for i in 0..GLOBAL_PER_MINUTE {
            let _ = l.admit(&format!("w{i}"), &note("x"), T0);
        }
        for i in 0..5 {
            assert_eq!(l.admit_alarm("a", T0 + i * 60_000), Ok(()), "{i}");
        }
        // 失控的重複排程仍有上限
        let burst = (0..20).filter(|_| l.admit_alarm("b", T0).is_ok()).count();
        assert_eq!(burst, GLOBAL_PER_MINUTE);
    }

    #[test]
    fn late_alarms_all_ring_and_expired_ones_are_reported() {
        let mut s = NotifySchedule::default();
        for (id, ago) in [("a1", 360), ("a2", 240), ("a3", 120), ("a4", 0)] {
            s.upsert(alarm(id, T0 - ago * 1_000), 0).expect(id);
        }
        // 同一個套件的一般通知仍只補發一則，不會因為有鬧鐘就被略過
        s.upsert(scheduled("com.deskkit.alarm", "n", T0 - 120_000), 0)
            .expect("n");
        let due = s.take_due(T0);
        let ids: Vec<&str> = due.fire.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["a2", "a3", "n", "a4"]);
        assert_eq!(due.missed.len(), 1);
        assert_eq!(due.missed[0].id, "a1");
        assert_eq!((due.expired, due.coalesced), (0, 0));
    }

    #[test]
    fn a_snoozed_alarm_comes_back_even_when_the_schedule_is_full() {
        let mut s = NotifySchedule::default();
        for i in 0..MAX_PENDING_PER_INSTANCE as u64 {
            s.upsert(alarm(&format!("a{i}"), T0 + i), 0).expect("room");
        }
        s.put_back(alarm("snoozed", T0 + 600_000));
        assert_eq!(s.entries().len(), MAX_PENDING_PER_INSTANCE + 1);
        let reloaded = NotifySchedule::from_entries(s.entries().to_vec());
        assert!(reloaded.entries().iter().any(|e| e.id == "snoozed"));
    }

    #[test]
    fn results_round_trip_and_keep_the_latest() {
        let mut store = NotifyStore::default();
        for i in 0..10 {
            store.record("k", &format!("a{i}"), NotifyOutcome::Fired, T0 + i, T0);
        }
        let events = store.events["k"].clone();
        assert_eq!(events.len(), MAX_NOTIFY_EVENTS);
        assert!(events.windows(2).all(|w| w[0].seq < w[1].seq));
        assert_eq!(parse_events(&events_to_wire(&events)), events);
        assert_eq!(NotifyStore::from_json(&store.to_json()), store);
        assert_eq!(parse_events("x|1;a;boom;2|3;b;late;4").len(), 1);
        assert_eq!(parse_events(""), Vec::new());
    }

    #[test]
    fn a_ring_cut_off_by_a_crash_counts_as_unanswered() {
        let mut store = NotifyStore::default();
        store.record("k", "a", NotifyOutcome::Fired, T0, T0);
        store.record("k", "a", NotifyOutcome::Dismissed, T0, T0 + 1);
        store.record("k", "b", NotifyOutcome::Late, T0, T0 + 2);
        store.record("other", "c", NotifyOutcome::Dropped, T0, T0);
        assert_eq!(store.close_interrupted(T0 + 9), ["k"]);
        let last = store.events["k"].last().cloned();
        assert_eq!(
            last.map(|e| (e.id, e.outcome)),
            Some(("b".to_string(), NotifyOutcome::Unanswered))
        );
        assert_eq!(store.close_interrupted(T0 + 10), Vec::<String>::new());
    }

    const T0: u64 = 1_800_000_000_000;

    #[test]
    fn a_postponed_reminder_keeps_its_deadline() {
        let mut entry = scheduled("k", "shared:e", T0);
        entry.notification.expires_after_secs = Some(100);
        let once = entry.postponed(T0 + 5_000).expect("still useful");
        assert_eq!(once.at_ms, T0 + 65_000);
        assert_eq!(once.notification.expires_after_secs, Some(35));
        assert_eq!(once.postponed(T0 + 65_000), None);
    }

    #[test]
    fn shared_reminders_are_all_kept_after_a_sleep() {
        let mut s = NotifySchedule::default();
        for i in 0..4 {
            s.upsert(scheduled("k", &format!("shared:{i}"), T0), 0)
                .expect("room");
        }
        s.upsert(scheduled("k", "day", T0), 0).expect("room");
        assert_eq!(s.take_due(T0 + 120_000).fire.len(), 5);
    }

    #[test]
    fn sanitizing_strips_controls_and_bidi_overrides_and_limits_length() {
        assert_eq!(sanitize_text("a\u{7}b\u{202E}c\r\nd\te", 64), "abc d e");
        // 零寬、阿拉伯字母標記、BOM 與標籤字元：看不見，也不能讓相同內容躲過重複檢查
        assert_eq!(
            sanitize_text(
                "專\u{200B}注\u{200D}結\u{2060}束\u{FEFF}\u{061C}\u{E0041}\u{E007F}",
                64
            ),
            "專注結束"
        );
        assert_eq!(sanitize_text("  hi  ", 64), "hi");
        let long = "字".repeat(300);
        let cut = sanitize_text(&long, MAX_BODY_CHARS);
        assert_eq!(cut.chars().count(), MAX_BODY_CHARS);
        assert!(cut.ends_with('…'));
        assert_eq!(
            note("\u{0}\u{1}").sanitized(),
            Err(NotifyError::Invalid),
            "a title of only control characters is empty"
        );
        let clamped = Notification {
            expires_after_secs: Some(u32::MAX),
            ..note("t")
        }
        .sanitized()
        .unwrap();
        assert_eq!(clamped.expires_after_secs, Some(MAX_EXPIRES_SECS));
        assert_eq!(
            note("t").expires_ms(),
            u64::from(DEFAULT_EXPIRES_SECS) * 1_000
        );
    }

    #[test]
    fn ids_are_short_printable_ascii() {
        assert!(validate_notification_id("phase-end").is_ok());
        assert!(validate_notification_id(&"a".repeat(64)).is_ok());
        for bad in ["", "has space", "中文", &"a".repeat(65), "tab\t"] {
            assert_eq!(
                validate_notification_id(bad),
                Err(NotifyError::Invalid),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn limiter_allows_a_burst_of_three_then_refills_one_per_five_minutes() {
        let mut l = NotifyLimiter::default();
        for i in 0..3 {
            assert_eq!(
                l.admit("w", &note(&format!("n{i}")), T0),
                Ok(Admit::Deliver)
            );
        }
        assert_eq!(l.admit("w", &note("n3"), T0), Err(NotifyError::RateLimited));
        assert_eq!(
            l.admit("w", &note("n4"), T0 + REFILL_MS - 1),
            Err(NotifyError::RateLimited)
        );
        assert_eq!(
            l.admit("w", &note("n5"), T0 + REFILL_MS),
            Ok(Admit::Deliver)
        );
        assert_eq!(
            l.admit("w", &note("n6"), T0 + REFILL_MS + 1),
            Err(NotifyError::RateLimited)
        );
        // 很久之後最多回補到 3 則
        let later = T0 + 10 * REFILL_MS;
        for i in 0..3 {
            assert_eq!(
                l.admit("w", &note(&format!("m{i}")), later),
                Ok(Admit::Deliver)
            );
        }
        assert_eq!(
            l.admit("w", &note("m3"), later),
            Err(NotifyError::RateLimited)
        );
    }

    #[test]
    fn limiter_caps_each_widget_per_day() {
        let mut l = NotifyLimiter::default();
        let mut delivered = 0;
        // 每 5 分鐘一則：額度永遠夠，只有每日上限會擋
        for i in 0..2 * DAILY_CAP as u64 {
            if l.admit("w", &note(&format!("n{i}")), T0 + i * REFILL_MS) == Ok(Admit::Deliver) {
                delivered += 1;
            }
        }
        assert_eq!(
            delivered, DAILY_CAP,
            "tokens never run out at one per refill period"
        );
        // 任何 24 小時內都不會超過每日上限
        let mut l = NotifyLimiter::default();
        let mut times = Vec::new();
        for i in 0..2 * DAY_MS / REFILL_MS {
            let t = T0 + i * REFILL_MS;
            if l.admit("w", &note(&format!("n{i}")), t) == Ok(Admit::Deliver) {
                times.push(t);
            }
        }
        for (i, &t) in times.iter().enumerate() {
            let in_window = times[i..].iter().take_while(|&&u| u - t < DAY_MS).count();
            assert!(in_window <= DAILY_CAP, "{in_window}");
        }
    }

    /// 番茄鐘一輪：專注、短休息 ×3，第 4 輪專注後長休息（分鐘）。
    fn pomodoro_phase_ends(start_ms: u64, focus_min: u64, until_ms: u64) -> Vec<(u64, bool)> {
        let mut ends = Vec::new();
        let mut t = start_ms;
        let mut i = 0u64;
        loop {
            let is_focus = i % 2 == 0;
            let minutes = if is_focus {
                focus_min
            } else if i % 8 == 7 {
                15
            } else {
                5
            };
            t += minutes * MINUTE_MS;
            if t > until_ms {
                return ends;
            }
            ends.push((t, is_focus));
            i += 1;
        }
    }

    fn phase_end_note(is_focus: bool) -> Notification {
        Notification {
            title: if is_focus {
                "專注結束"
            } else {
                "休息結束"
            }
            .to_string(),
            body: String::new(),
            urgency: Urgency::TimeSensitive,
            on_click: ClickAction::RevealWidget,
            expires_after_secs: Some(600),
        }
    }

    #[test]
    fn limiter_never_drops_the_fastest_pomodoro_cycle() {
        // 專注 10 分鐘（設定下限）＋休息 5 分鐘，連續 4 小時：每次階段結束都要提醒
        let mut l = NotifyLimiter::default();
        let ends = pomodoro_phase_ends(T0, 10, T0 + 4 * 60 * MINUTE_MS);
        assert!(ends.len() >= 27, "{}", ends.len());
        for (t, is_focus) in ends {
            assert_eq!(
                l.admit("com.deskkit.pomodoro", &phase_end_note(is_focus), t),
                Ok(Admit::Deliver),
                "dropped at +{} min",
                (t - T0) / MINUTE_MS
            );
        }
        // 兩個預設 25/5 的番茄鐘共用額度，錯開 3 分鐘開始，連續 8 小時也都送得出去
        let mut l = NotifyLimiter::default();
        let mut ends = pomodoro_phase_ends(T0, 25, T0 + 8 * 60 * MINUTE_MS);
        ends.extend(pomodoro_phase_ends(
            T0 + 3 * MINUTE_MS,
            25,
            T0 + 8 * 60 * MINUTE_MS,
        ));
        ends.sort_unstable();
        for (t, is_focus) in ends {
            assert_eq!(
                l.admit("com.deskkit.pomodoro", &phase_end_note(is_focus), t),
                Ok(Admit::Deliver)
            );
        }
    }

    #[test]
    fn schedule_changes_have_a_per_widget_budget() {
        let mut b = ScheduleChangeBudget::default();
        for _ in 0..SCHEDULE_CHANGE_BURST {
            assert!(b.try_charge("w", T0));
        }
        assert!(!b.try_charge("w", T0));
        assert!(b.try_charge("other", T0), "budgets are per widget");
        assert!(!b.try_charge("w", T0 + SCHEDULE_CHANGE_REFILL_MS - 1));
        assert!(b.try_charge("w", T0 + SCHEDULE_CHANGE_REFILL_MS));
        assert!(!b.try_charge("w", T0 + SCHEDULE_CHANGE_REFILL_MS));
        // 一秒一次的重新排程最後只剩每 15 秒一次
        let mut granted = 0;
        for s in 0..600u64 {
            if b.try_charge("w", T0 + 60_000 + s * 1_000) {
                granted += 1;
            }
        }
        assert!(granted <= SCHEDULE_CHANGE_BURST as usize + 41, "{granted}");
        // 時鐘往回調不多給額度
        let mut b = ScheduleChangeBudget::default();
        for _ in 0..SCHEDULE_CHANGE_BURST {
            assert!(b.try_charge("w", T0));
        }
        assert!(!b.try_charge("w", T0 - 3_600_000));
    }

    #[test]
    fn limiter_shares_budget_between_instances_and_caps_globally() {
        let mut l = NotifyLimiter::default();
        // 同一套件的實例共用額度：鍵是套件 ID
        for i in 0..3 {
            assert_eq!(
                l.admit("pomo", &note(&format!("n{i}")), T0),
                Ok(Admit::Deliver)
            );
        }
        assert_eq!(
            l.admit("pomo", &note("x"), T0),
            Err(NotifyError::RateLimited)
        );
        // 全部小工具合計每分鐘最多 6 則
        for i in 0..3 {
            assert_eq!(
                l.admit("b", &note(&format!("n{i}")), T0 + 1),
                Ok(Admit::Deliver)
            );
        }
        assert_eq!(
            l.admit("c", &note("n"), T0 + 2),
            Err(NotifyError::RateLimited)
        );
        assert_eq!(
            l.admit("c", &note("n"), T0 + MINUTE_MS + 2),
            Ok(Admit::Deliver)
        );
    }

    #[test]
    fn identical_content_within_a_minute_is_dropped_unless_time_sensitive() {
        let mut l = NotifyLimiter::default();
        assert_eq!(l.admit("w", &note("same"), T0), Ok(Admit::Deliver));
        assert_eq!(
            l.admit("w", &note("same"), T0 + 1_000),
            Ok(Admit::Duplicate)
        );
        let urgent = Notification {
            urgency: Urgency::TimeSensitive,
            ..note("same")
        };
        assert_eq!(l.admit("w", &urgent, T0 + 2_000), Ok(Admit::Deliver));
        // 時間敏感也不繞過上限
        assert_eq!(l.admit("w", &urgent, T0 + 3_000), Ok(Admit::Deliver));
        assert_eq!(
            l.admit("w", &urgent, T0 + 4_000),
            Err(NotifyError::RateLimited)
        );
        // 一分鐘後同內容可以再送（額度回補後）
        assert_eq!(
            l.admit("w", &note("same"), T0 + REFILL_MS),
            Ok(Admit::Deliver)
        );
    }

    #[test]
    fn limiter_does_not_grant_credit_when_the_clock_jumps_backwards() {
        let mut l = NotifyLimiter::default();
        for i in 0..3 {
            assert_eq!(
                l.admit("w", &note(&format!("n{i}")), T0),
                Ok(Admit::Deliver)
            );
        }
        assert_eq!(
            l.admit("w", &note("back"), T0 - REFILL_MS * 3),
            Err(NotifyError::RateLimited)
        );
    }

    #[test]
    fn schedule_upserts_by_instance_and_id_and_enforces_the_quota() {
        let mut s = NotifySchedule::default();
        assert!(s.upsert(scheduled("a", "phase-end", T0 + 10), T0).is_ok());
        assert!(s.upsert(scheduled("a", "phase-end", T0 + 20), T0).is_ok());
        assert_eq!(s.entries().len(), 1);
        assert_eq!(s.next_due_ms(), Some(T0 + 20));
        for i in 1..MAX_PENDING_PER_INSTANCE {
            assert!(
                s.upsert(scheduled("a", &format!("x{i}"), T0 + 30), T0)
                    .is_ok()
            );
        }
        assert_eq!(
            s.upsert(scheduled("a", "one-more", T0 + 30), T0),
            Err(NotifyError::QuotaExceeded)
        );
        // 覆寫既有 id 不受上限影響；其他實例各自計算
        assert!(s.upsert(scheduled("a", "x1", T0 + 40), T0).is_ok());
        assert!(s.upsert(scheduled("a#2", "x1", T0 + 40), T0).is_ok());
        assert_eq!(
            s.upsert(scheduled("a", "far", T0 + MAX_SCHEDULE_AHEAD_MS + 1), T0),
            Err(NotifyError::Invalid)
        );
        assert!(s.cancel("a", "x1"));
        assert!(!s.cancel("a", "x1"));
        assert_eq!(s.cancel_instance("a"), MAX_PENDING_PER_INSTANCE - 1);
        assert_eq!(s.cancel_widget("a"), 1, "a#2 belongs to package a");
        assert_eq!(s.entries().len(), 0);
    }

    #[test]
    fn due_entries_fire_once_and_expired_ones_are_dropped() {
        let mut s = NotifySchedule::default();
        s.upsert(scheduled("a", "soon", T0 + 1_000), T0).unwrap();
        s.upsert(scheduled("b", "old", T0 - 2 * 900_000), T0)
            .unwrap();
        let due = s.take_due(T0);
        assert_eq!(due.fire.len(), 0);
        assert_eq!(due.expired, 1);
        let due = s.take_due(T0 + 1_000);
        assert_eq!(due.fire.len(), 1);
        assert!(s.take_due(T0 + 2_000).fire.is_empty(), "fires exactly once");
        assert_eq!(s.next_due_ms(), None);
    }

    #[test]
    fn clock_jumps_forward_replay_one_per_widget_and_backward_just_waits() {
        let mut s = NotifySchedule::default();
        for (i, at) in [T0, T0 + 60_000, T0 + 120_000].into_iter().enumerate() {
            s.upsert(scheduled("pomo", &format!("p{i}"), at), T0)
                .unwrap();
            s.upsert(scheduled("pomo#2", &format!("q{i}"), at + 1), T0)
                .unwrap();
        }
        s.upsert(scheduled("count", "day", T0 + 30_000), T0)
            .unwrap();
        // 睡了 5 分鐘：每個小工具只補發最新一則
        let due = s.take_due(T0 + 300_000);
        let fired: Vec<_> = due.fire.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(fired, vec!["day", "q2"]);
        assert_eq!(due.coalesced, 5);
        // 時鐘往回調：還沒到就不送
        s.upsert(scheduled("pomo", "later", T0 + 600_000), T0)
            .unwrap();
        assert_eq!(s.take_due(T0 - 3_600_000).fire.len(), 0);
        assert_eq!(s.next_due_ms(), Some(T0 + 600_000));
        // 準時到期的不合併
        let mut s = NotifySchedule::default();
        s.upsert(scheduled("pomo", "a", T0), T0).unwrap();
        s.upsert(scheduled("pomo#2", "b", T0), T0).unwrap();
        assert_eq!(s.take_due(T0 + 500).fire.len(), 2);
    }

    #[test]
    fn store_round_trips_and_damaged_files_keep_the_opt_out() {
        let mut store = NotifyStore::default();
        store
            .per_widget
            .insert("com.deskkit.pomodoro".into(), false);
        store
            .scheduled
            .push(scheduled("com.deskkit.countdown", "target-day", T0));
        let raw = store.to_json();
        assert_eq!(NotifyStore::from_json(&raw), store);
        assert!(!store.allows("com.deskkit.pomodoro"));
        assert!(store.allows("com.deskkit.countdown"));
        assert_eq!(NotifyStore::load_json(&raw).1, StoreLoad::Intact);
        // 完全讀不懂：全域開關視為關閉，不因損壞而重新開啟
        for corrupt in ["{not json", "", "[1, 2]"] {
            let (loaded, state) = NotifyStore::load_json(corrupt);
            assert_eq!(state, StoreLoad::Corrupt, "{corrupt:?}");
            assert!(!loaded.global_enabled && loaded.scheduled.is_empty());
        }
        // 版本較新：保留開關，丟掉看不懂的排程
        let mut off = store.clone();
        off.global_enabled = false;
        let newer = off.to_json().replace("\"version\": 1", "\"version\": 99");
        let (loaded, state) = NotifyStore::load_json(&newer);
        assert_eq!(state, StoreLoad::Recovered);
        assert!(!loaded.global_enabled);
        assert_eq!(loaded.per_widget, store.per_widget);
        assert_eq!(loaded.scheduled, Vec::new());
        // 部分欄位損壞：讀得到的開關照舊，讀不到全域開關時視為關閉
        let (loaded, state) = NotifyStore::load_json(
            r#"{"version": 1, "global_enabled": true, "scheduled": "oops"}"#,
        );
        assert_eq!(state, StoreLoad::Recovered);
        assert!(loaded.global_enabled);
        let (loaded, _) =
            NotifyStore::load_json(r#"{"version": 1, "per_widget": {"a": false, "b": 3}}"#);
        assert!(!loaded.global_enabled);
        assert_eq!(loaded.per_widget.len(), 1);
        // 載回的排程再清理一次：無效項目丟掉
        let entries = vec![
            scheduled("com.deskkit.countdown", "ok", T0),
            scheduled("com.deskkit.countdown", "bad id", T0),
            scheduled("not a key!", "ok", T0),
        ];
        assert_eq!(NotifySchedule::from_entries(entries).entries().len(), 1);
    }
}
