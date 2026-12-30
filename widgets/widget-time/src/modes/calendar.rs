//! 行事曆模式：今日焦點、月曆、農曆與近期行程。
//!
//! 未連結任何來源時日期與月曆照常顯示，只有行程區說明「請登入帳號」
//! （宿主表示這個版本不能登入時為「未連結行事曆」），也不請宿主同步。

mod large;
pub(crate) mod reminders;
mod vertical;

use deskkit_sdk::time::{
    HOST_TZ_NEXT_CONFIG_KEY, LocalDateTime, civil_from_days, config_pairs, days_from_civil,
    days_in_month, parse_tz_next,
};
use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, ConfigMemory, FONT_BODY_MIN_DIP, FONT_CAPTION_MIN_DIP,
    FONT_SECONDARY_MIN_DIP, Refresh, SemanticColor, UiNode, WidgetSize, host_request_wakeup,
    refresh,
};

use self::reminders::EventReminders;
use crate::almanac::moment_tiny;
use crate::events::{AccountState, EventRow, EventsState, Press, SyncStatus, fit, fit_host, wrap};
use crate::lunar::{format_lunar_date, format_lunar_short, lunar_from_epoch_day};
use crate::shared::{
    Env, caption, card, card_row, centered, centered_caption, centered_row, flexible_text, hstack,
    is_on, middle_column, next_minute, slim_card, slim_fill, subtitle, text, title, vstack,
    weekday_text,
};

/// 定期重新同步行程的間隔（毫秒）。
const RESYNC_INTERVAL_MS: u64 = 15 * 60 * 1_000;

/// 兩次「立即更新」的最短間隔（與宿主的同步節流一致）。
const REFRESH_GAP_MS: u64 = 10_000;
/// 剛加入來源時，等多久還沒有任何結果就不再說「更新中」。
const FIRST_SYNC_WAIT_MS: u64 = 30_000;

/// 行程來源設定；任一有值，或宿主回報有已連結的帳號，即視為有來源。
const SOURCE_KEYS: [&str; 4] = [
    "ics_url",
    "google_client_id",
    "google_client_secret",
    "ms_client_id",
];

/// 可被卡片動作改變的設定鍵（見 [`ConfigMemory`]）。
const ACTION_MIRRORED_KEYS: &[&str] = &["calendar_display_style"];

const MONTH_NAMES: [&str; 12] = [
    "一月",
    "二月",
    "三月",
    "四月",
    "五月",
    "六月",
    "七月",
    "八月",
    "九月",
    "十月",
    "十一月",
    "十二月",
];

/// 尚未連結任何來源時，行程區的說明：宿主表示可以登入。
const SIGN_IN_LABEL: &str = "請登入帳號";
/// 同上：宿主沒有提供登入（只能加入訂閱網址）。
const NOT_LINKED_LABEL: &str = "未連結行事曆";

/// 4×2 左側日期欄寬度 (DIP)。
const DATE_COLUMN_DIP: f32 = 84.0;
/// 農曆焦點 4×2 左側日期欄寬度，與 2×2 的內容同寬 (DIP)。
const FOCUS_COLUMN_DIP: f32 = 128.0;
/// 2×1 左側日期欄寬度 (DIP)。
const SLIM_DATE_COLUMN_DIP: f32 = 38.0;
/// 行程色條字級 (DIP)：色條高約為字級 1.25 倍，跨滿兩行。
const EVENT_BAR_DIP: f32 = 24.0;
/// 未連結提示前的空色條字級 (DIP)：一行高。
const SIGN_IN_BAR_DIP: f32 = 12.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    AppleSplit,
    MonthGrid,
    LunarFocus,
    /// 國曆大字與直排農曆
    LunarVertical,
}

/// 行程區的版面預算（寬度單位為百分之一 em，見 [`fit`]）。
///
/// 沙盒內無法量測字型：先把文字截到欄寬以內，過長的標題才不會擠壓旁邊的日期與月曆。
#[derive(Debug, Clone, Copy)]
struct PanelSpec {
    max_rows: usize,
    title_units: u32,
    detail_units: u32,
}

const PANEL_MEDIUM: PanelSpec = PanelSpec {
    max_rows: 3,
    title_units: 1_420,
    detail_units: 1_560,
};
/// 農曆焦點 4×2 的右欄（162 DIP）。
const PANEL_FOCUS: PanelSpec = PanelSpec {
    max_rows: 3,
    title_units: 1_100,
    detail_units: 1_200,
};
/// 2×4 訊息的寬度預算（每行）。
const TALL_MESSAGE_UNITS: u32 = 1_020;
/// 2×1 訊息的寬度預算（每行）。
const SHORT_MESSAGE_UNITS: u32 = 720;
/// 點行程的動作識別碼前綴，之後接連結的雜湊（連結本身可能含會議密碼，不放進動作與記錄）。
pub(crate) const OPEN_PREFIX: &str = "open_event:";
/// 點過之後的說明停留多久。
const PRESS_TTL_MS: u64 = 8_000;
/// 2×2 行程標題的寬度預算。
const SMALL_TITLE_UNITS: u32 = 880;
/// 2×2 與 2×4 網域的寬度預算。
const SMALL_HOST_UNITS: u32 = 960;
/// 2×1 網域的寬度預算。
const SHORT_HOST_UNITS: u32 = 680;

/// 月曆格的字級與列數。
#[derive(Debug, Clone, Copy)]
struct GridSpec {
    day_size: f32,
    header_size: f32,
    gap: f32,
    /// 至少排幾週（雙月並排時兩個月共用同一組列高）
    min_weeks: usize,
}

/// 2×2 與 4×2 月曆格的卡片內距 (DIP)。
const SMALL_MONTH_PADDING_DIP: f32 = 12.0;

impl GridSpec {
    const fn new(day_size: f32, header_size: f32, gap: f32) -> Self {
        Self {
            day_size,
            header_size,
            gap,
            min_weeks: 0,
        }
    }
}

/// 行事曆模式的狀態。
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // 各自獨立的顯示開關，不構成狀態機
pub(crate) struct Calendar {
    memory: ConfigMemory,
    start_monday: bool,
    show_lunar: bool,
    show_events: bool,
    style: Style,
    events: EventsState,
    account: AccountState,
    /// 來源設定的指紋（只用來偵測變更，不保存設定內容）；`None` 表示還沒收到來源設定
    source_fingerprint: Option<u64>,
    has_source: bool,
    /// 來源設定中有值（不含宿主回報的帳號）
    configured_source: bool,
    /// 宿主告知這個版本可以登入 Google 或 Microsoft
    sign_in_available: bool,
    last_sync_ms: u64,
    last_epoch_day: Option<i64>,
    /// 卡片上的「立即更新」
    refresh: Refresh,
    /// 點行程後的說明何時收起；`None` 表示還沒開始計時或沒有在顯示
    press_until: Option<u64>,
    /// 行程開始前的提醒
    reminders: EventReminders,
    /// 上次喚醒時行程區的可見狀態
    visible_signature: (usize, bool, Option<Status>),
}

/// 已連結來源、沒有行程可列時的狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Loading,
    Failed,
    Reconnect,
    Empty,
}

impl Status {
    const fn text(self) -> &'static str {
        match self {
            Self::Loading => "更新中…",
            Self::Failed => "無法更新行程",
            Self::Reconnect => "帳號需要重新連結",
            Self::Empty => "沒有行程",
        }
    }

    /// 窄卡用的四字說法。
    const fn short(self) -> &'static str {
        match self {
            Self::Failed => "無法更新",
            Self::Reconnect => "重新連結",
            other => other.text(),
        }
    }
}

impl Default for Calendar {
    fn default() -> Self {
        Self {
            memory: ConfigMemory::default(),
            start_monday: false,
            show_lunar: true,
            show_events: true,
            style: Style::AppleSplit,
            events: EventsState::default(),
            account: AccountState::default(),
            source_fingerprint: None,
            has_source: false,
            configured_source: false,
            sign_in_available: false,
            last_sync_ms: 0,
            last_epoch_day: None,
            refresh: Refresh::new("sync_calendar", REFRESH_GAP_MS),
            press_until: None,
            reminders: EventReminders::default(),
            visible_signature: (0, false, None),
        }
    }
}

/// 卡片動作對應的宿主動作；不是行事曆動作時為 `None`。
pub(crate) fn host_action(action_id: &str) -> Option<&'static str> {
    Some(match action_id {
        "sync_calendar" => "calendar/sync",
        "connect_google" => "calendar/connect?google",
        "connect_microsoft" => "calendar/connect?microsoft",
        "disconnect_google" => "calendar/disconnect?google",
        "disconnect_microsoft" => "calendar/disconnect?microsoft",
        _ => return None,
    })
}

/// FNV-1a。
fn mix(hash: u64, text: &str) -> u64 {
    text.bytes()
        .chain(std::iter::once(0xff))
        .fold(hash, |h, byte| {
            (h ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

impl Calendar {
    /// 套用設定；回傳是否需要請宿主同步行程。
    pub(crate) fn configure(&mut self, config: &str) -> bool {
        let config = self.memory.changed_only(config, ACTION_MIRRORED_KEYS);
        let was_needed = self.needs_events();
        let mut fingerprint = 0xcbf2_9ce4_8422_2325_u64;
        let (mut source_seen, mut linked) = (false, false);
        for (key, value) in config_pairs(&config) {
            match key {
                "start_monday" => self.start_monday = is_on(value),
                "calendar_show_lunar" => self.show_lunar = is_on(value),
                "event_reminder" => self.reminders.set_lead(value),
                HOST_TZ_NEXT_CONFIG_KEY => self.reminders.set_next_change(parse_tz_next(value)),
                "show_events" => self.show_events = is_on(value),
                "calendar_display_style" => {
                    self.style = match value {
                        "month_grid" => Style::MonthGrid,
                        "lunar_focus" => Style::LunarFocus,
                        "lunar_vertical" => Style::LunarVertical,
                        _ => Style::AppleSplit,
                    };
                }
                refresh::RESULT_KEY => self.refresh.apply_result(Some(value)),
                "calendar_sign_in_state" => self.sign_in_available = value == "available",
                key if SOURCE_KEYS.contains(&key) => {
                    source_seen = true;
                    linked |= !value.is_empty();
                    fingerprint = mix(mix(fingerprint, key), value);
                }
                _ => {}
            }
        }
        // 宿主只回寫同步結果時不含來源設定：維持原本的判斷
        let was_linked = self.has_source;
        let mut changed = false;
        if source_seen {
            changed = self.source_fingerprint != Some(fingerprint);
            self.source_fingerprint = Some(fingerprint);
            self.configured_source = linked;
        }
        for (key, value) in config_pairs(&config) {
            if key == "calendar_account_state" {
                self.account.apply(value);
            }
        }
        self.has_source = self.configured_source || self.account.any_linked();
        if was_linked != self.has_source {
            // 來源剛加入或剛移除：舊行程不留在卡面上
            self.events = EventsState::default();
        }
        for (key, value) in config_pairs(&config) {
            if key == "calendar_events_state" {
                self.apply_events(value);
            }
        }
        // 移除最後一個來源時也同步一次，讓宿主清掉它保存的舊行程；從未連結則完全不打擾宿主
        self.needs_events() && (was_linked || self.has_source) && (changed || !was_needed)
    }

    /// 行程要顯示在卡片上，或要用來提醒。
    const fn needs_events(&self) -> bool {
        self.show_events || self.reminders.is_on()
    }

    /// 載入時：宿主還保存著哪些行程提醒。
    pub(crate) fn restore_reminders(&mut self, raw: &str) {
        self.reminders.restore(raw);
    }

    fn apply_events(&mut self, wire: &str) {
        let Some(parsed) = EventsState::parse(wire) else {
            return;
        };
        match parsed.status {
            SyncStatus::Failed => self.events.merge_failed(&parsed),
            _ => self.events = parsed,
        }
    }

    /// 行程資料附帶的本機時區。
    pub(crate) const fn wire_tz(&self) -> Option<i32> {
        self.events.tz_minutes
    }

    pub(crate) const fn mark_synced(&mut self, now_ms: u64) {
        self.last_sync_ms = now_ms;
    }

    /// 使用者要求立即更新；回傳是否該請宿主同步。
    pub(crate) fn request_refresh(&mut self) -> bool {
        self.refresh.request()
    }

    /// 更新按鈕的狀態下一次該變的時間。
    pub(crate) const fn next_refresh_change(&self) -> Option<u64> {
        self.refresh.next_wakeup()
    }

    /// 點了一筆行程；回傳要請宿主開啟的連結。
    ///
    /// 帳號服務自己的行程頁面點一次就開；其他連結可能是邀請人寫的，先顯示網域，再點一次才開。
    pub(crate) fn press_event(&mut self, action_id: &str) -> Option<String> {
        let rows = self.events.rows_mut();
        let at = rows
            .iter()
            .position(|row| open_action(row).as_deref() == Some(action_id))?;
        let open = rows[at].press == Press::Ask || rows[at].link_is_from_account();
        for row in rows.iter_mut() {
            row.press = Press::None;
        }
        rows[at].press = if open { Press::Opening } else { Press::Ask };
        self.press_until = None;
        open.then(|| rows[at].link.clone())
    }

    /// 說明顯示一段時間後收起；回傳（是否收起, 下次要醒來的時間）。
    fn settle_press(&mut self, now_ms: u64) -> (bool, Option<u64>) {
        let rows = self.events.rows_mut();
        if rows.iter().all(|row| row.press == Press::None) {
            self.press_until = None;
            return (false, None);
        }
        let until = *self.press_until.get_or_insert(now_ms + PRESS_TTL_MS);
        if now_ms < until {
            return (false, Some(until));
        }
        for row in rows {
            row.press = Press::None;
        }
        self.press_until = None;
        (true, None)
    }

    /// 是否到了定期重新同步的時間（不顯示行程也不提醒，或沒有來源時永遠不需要）。
    pub(crate) const fn sync_due(&mut self, now_ms: u64) -> bool {
        if !self.needs_events() || !self.has_source {
            return false;
        }
        if self.last_sync_ms == 0 {
            // 載入時已要求過同步：從第一次喚醒起算下一輪
            self.last_sync_ms = now_ms;
            return false;
        }
        if now_ms < self.last_sync_ms {
            // 系統時間往回調：從現在重新起算，不會停到時間追上為止
            self.last_sync_ms = now_ms;
        }
        now_ms - self.last_sync_ms >= RESYNC_INTERVAL_MS
    }

    /// 只有跨日、行程結束或狀態訊息出現／過期時才需要重繪。
    pub(crate) fn wakeup(&mut self, env: Env) -> bool {
        self.reminders.sync(&self.events, env);
        let (settled, press_wakeup) = self.settle_press(env.now_ms);
        // 整分的喚醒更早時不必改：那時還沒到期，會再約一次
        if let Some(at) = press_wakeup.filter(|at| *at < next_minute(env.now_ms)) {
            let _ = host_request_wakeup(at);
        }
        let today = Today::at(env);
        let signature = (
            self.upcoming(&today).len(),
            self.account.fresh_message(today.unix_secs).is_some(),
            self.status(&today),
        );
        let refreshed = self.refresh.observe(env.now_ms);
        let changed = refreshed
            || settled
            || self.last_epoch_day != Some(today.date.epoch_day)
            || (self.show_events && signature != self.visible_signature);
        self.last_epoch_day = Some(today.date.epoch_day);
        self.visible_signature = signature;
        changed
    }

    pub(crate) const fn cycle_style(&mut self) {
        self.style = match self.style {
            Style::AppleSplit => Style::MonthGrid,
            Style::MonthGrid => Style::LunarFocus,
            Style::LunarFocus => Style::LunarVertical,
            Style::LunarVertical => Style::AppleSplit,
        };
    }

    pub(crate) fn render(&self, size: WidgetSize, env: Env) -> UiNode {
        let today = Today::at(env);
        if self.style == Style::LunarVertical {
            return self.render_vertical(size, &today);
        }
        match size {
            WidgetSize::Narrow1x2 => self.render_narrow(&today),
            WidgetSize::Short2x1 => self.render_short(&today),
            WidgetSize::Small2x2 => self.render_small(&today),
            WidgetSize::Tall2x4 => self.render_tall(&today),
            WidgetSize::Medium4x2 => self.render_medium(&today),
            WidgetSize::Large4x4 => self.render_large(&today),
            WidgetSize::XLarge6x4 => self.render_xlarge(&today),
        }
    }

    // ---- 行程 ----

    fn upcoming(&self, today: &Today) -> Vec<&EventRow> {
        self.events.upcoming(today.date.epoch_day, today.minute)
    }

    /// 行程區內容；沒有值得顯示的東西時為 `None`，由版面改放月曆或日期資訊。
    fn agenda(&self, today: &Today, spec: PanelSpec) -> Option<Vec<UiNode>> {
        if !self.show_events {
            return None;
        }
        if let Some(message) = self.account.fresh_message(today.unix_secs) {
            return Some(
                wrap(message, spec.detail_units, 3)
                    .into_iter()
                    .map(caption)
                    .collect(),
            );
        }
        let rows = self.upcoming(today);
        if rows.is_empty() {
            return None;
        }
        Some(
            rows.into_iter()
                .take(spec.max_rows)
                .map(|row| event_row(row, today.date.epoch_day, spec))
                .collect(),
        )
    }

    /// 尚未連結任何來源、也沒有行程可列時的說明文字。
    fn sign_in_label(&self, today: &Today) -> Option<&'static str> {
        (self.show_events && !self.has_source && self.upcoming(today).is_empty()).then_some(
            if self.sign_in_available {
                SIGN_IN_LABEL
            } else {
                NOT_LINKED_LABEL
            },
        )
    }

    /// 同上，前面加一條灰色的空色條。
    fn sign_in_hint(&self, today: &Today) -> Option<UiNode> {
        self.sign_in_label(today).map(|label| {
            hstack(
                6.0,
                vec![
                    text("[bar]", SIGN_IN_BAR_DIP, 400, SemanticColor::Tertiary),
                    flexible_text(label, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary),
                    UiNode::Spacer,
                ],
            )
        })
    }

    /// 已連結來源、沒有行程可列時的狀態；有行程可列時為 `None`。
    fn status(&self, today: &Today) -> Option<Status> {
        if !self.show_events || !self.has_source || !self.upcoming(today).is_empty() {
            None
        } else if self.events.status == SyncStatus::Failed {
            Some(Status::Failed)
        } else if self.account.needs_reconnect() {
            Some(Status::Reconnect)
        } else if self.events.status == SyncStatus::Unknown {
            let waited = today.now_ms.saturating_sub(self.last_sync_ms);
            Some(if self.last_sync_ms == 0 || waited < FIRST_SYNC_WAIT_MS {
                Status::Loading
            } else {
                Status::Failed
            })
        } else {
            Some(Status::Empty)
        }
    }

    /// 窄欄裡的狀態或登入說明（一行）。
    fn short_status(&self, today: &Today) -> Option<&'static str> {
        self.sign_in_label(today)
            .or_else(|| self.status(today).map(Status::short))
    }

    // ---- 立即更新 ----

    /// 只有連結了線上行事曆、而且顯示行程時才有東西可以更新。
    const fn refreshable(&self) -> bool {
        self.show_events && self.has_source
    }

    /// 更新的進行中與結果說明；暫時取代安靜的次要文字。
    fn note(&self) -> Option<&'static str> {
        self.refresh.note().filter(|_| self.refreshable())
    }

    /// 標題列：左為標題，右為次要文字與更新按鈕。
    fn header(&self, title: UiNode, quiet: Option<String>) -> UiNode {
        let mut row = vec![title, UiNode::Spacer];
        row.extend(quiet.map(caption));
        if self.refreshable() {
            row.push(self.refresh.button());
        }
        if row.len() == 2 {
            return row.swap_remove(0);
        }
        hstack(6.0, row)
    }

    /// 日期上方的星期列。
    fn weekday_header(&self, today: &Today) -> UiNode {
        self.header(weekday_node(today), None)
    }

    /// 平時的次要文字；更新時改為更新的說明。
    fn quiet_caption(&self, text: String) -> UiNode {
        subtitle(self.note().map_or(text, str::to_string))
    }

    // ---- 日期積木 ----

    fn lunar_short(&self, today: &Today) -> Option<String> {
        self.show_lunar
            .then(|| lunar_from_epoch_day(today.date.epoch_day).map(format_lunar_short))
            .flatten()
    }

    fn lunar_full(&self, today: &Today) -> Option<String> {
        self.show_lunar
            .then(|| lunar_from_epoch_day(today.date.epoch_day).map(format_lunar_date))
            .flatten()
    }

    /// 月份（＋農曆），例如 `十二月 · 冬月初一`。
    fn month_and_lunar(&self, today: &Today) -> String {
        let month = month_name(today.date.month);
        self.lunar_short(today)
            .map_or_else(|| month.to_string(), |lunar| format!("{month} · {lunar}"))
    }

    /// 農曆一行（前面加月相圖示）。
    fn moon_line(lunar: &str, size: f32) -> UiNode {
        flexible_text(format!("[moon] {lunar}"), size, 500, SemanticColor::Primary)
    }

    /// 月份標題列：左為月份，右為星期與農曆。
    fn month_header(&self, today: &Today) -> UiNode {
        let weekday = weekday_text(today.date.epoch_day);
        let right = self.lunar_short(today).map_or_else(
            || weekday.to_string(),
            |lunar| format!("{weekday} · {lunar}"),
        );
        self.header(
            title(month_name(today.date.month)),
            Some(self.note().map_or(right, str::to_string)),
        )
    }

    // ---- 月曆 ----

    /// 該月 1 日之前需要補的格數（依每週起始日）。
    fn leading_blanks(&self, year: i64, month: u32) -> usize {
        let monday_based = deskkit_sdk::time::weekday_from_days(days_from_civil(year, month, 1));
        let monday_based = usize::try_from(monday_based).unwrap_or(0);
        if self.start_monday {
            monday_based
        } else {
            (monday_based + 1) % 7
        }
    }

    /// 該月實際需要的週列數（4–6）。
    fn weeks_needed(&self, year: i64, month: u32) -> usize {
        let days = usize::try_from(days_in_month(year, month)).unwrap_or(31);
        (self.leading_blanks(year, month) + days).div_ceil(7)
    }

    /// 這個月不超過五週。
    fn fits_five_weeks(&self, today: &Today) -> bool {
        self.weeks_needed(today.date.year, today.date.month) <= 5
    }

    const fn is_weekend_column(&self, column: usize) -> bool {
        if self.start_monday {
            column >= 5
        } else {
            column == 0 || column == 6
        }
    }

    /// 7 欄月曆：表頭與當月日期，前後月份的格子留白。
    ///
    /// 今天以 `[today]` 紅圓標示，有行程的日期以 `[dot]` 在數字下加小圓點；週末為次要色。
    /// `today` 為 0 表示這個月沒有今天。
    fn month_grid(&self, year: i64, month: u32, today: u32, spec: GridSpec) -> UiNode {
        let headers = if self.start_monday {
            ["一", "二", "三", "四", "五", "六", "日"]
        } else {
            ["日", "一", "二", "三", "四", "五", "六"]
        };
        let first_day = days_from_civil(year, month, 1);
        let leading = self.leading_blanks(year, month);
        let days = days_in_month(year, month);
        let weeks = spec.min_weeks.max(self.weeks_needed(year, month));
        let total_cells = 7 * (weeks + 1);
        let blank = || text("[center] ", spec.day_size, 400, SemanticColor::Secondary);

        let mut cells = Vec::with_capacity(total_cells);
        cells.extend(headers.iter().map(|h| {
            text(
                format!("[center] {h}"),
                spec.header_size,
                600,
                SemanticColor::Secondary,
            )
        }));
        cells.extend((0..leading).map(|_| blank()));
        for day in 1..=days {
            let column = cells.len() % 7;
            cells.push(if day == today {
                text(
                    format!("[today] {day}"),
                    spec.day_size,
                    600,
                    SemanticColor::Danger,
                )
            } else {
                let marked =
                    self.show_events && self.events.has_mark(first_day + i64::from(day) - 1);
                let tag = if marked { "[dot]" } else { "[center]" };
                let color = if self.is_weekend_column(column) {
                    SemanticColor::Secondary
                } else {
                    SemanticColor::Primary
                };
                text(format!("{tag} {day}"), spec.day_size, 500, color)
            });
        }
        while cells.len() < total_cells {
            cells.push(blank());
        }
        UiNode::Grid {
            columns: 7,
            gap: spec.gap,
            padding: 0.0,
            children: cells,
        }
    }

    fn this_month(&self, today: &Today, spec: GridSpec) -> UiNode {
        self.month_grid(today.date.year, today.date.month, today.date.day, spec)
    }

    /// 旁邊或下面還有別的內容的小月曆；需要六週的月份字級略縮。
    fn compact_grid(&self, today: &Today) -> UiNode {
        let size = if self.fits_five_weeks(today) {
            FONT_SECONDARY_MIN_DIP
        } else {
            FONT_CAPTION_MIN_DIP
        };
        self.this_month(today, GridSpec::new(size, FONT_CAPTION_MIN_DIP, 0.0))
    }

    /// 2×2 與 4×2 的月曆卡。橫跨六週的月份放不下標題列：省略標題，
    /// 不讓最後一週壓進卡片內距，也不把字縮到難以辨識。
    fn compact_month(&self, today: &Today, header: UiNode) -> UiNode {
        let mut children = Vec::with_capacity(2);
        if self.fits_five_weeks(today) {
            // 內距縮小讓每一列高一點；標題往內縮，仍對齊其他卡片的左右緣
            let inset = || vstack(0.0, Vec::new()).with_width(4.0);
            children.push(hstack(
                0.0,
                vec![inset(), header.with_flex_share(1.0), inset()],
            ));
        }
        // 列距只有 19 DIP：用最小的字級，行程的圓點才落在兩列之間
        children.push(self.this_month(
            today,
            GridSpec::new(FONT_CAPTION_MIN_DIP, FONT_CAPTION_MIN_DIP, 0.0),
        ));
        UiNode::VStack {
            gap: 1.0,
            padding: SMALL_MONTH_PADDING_DIP,
            children,
        }
    }

    // ---- 2×2 ----

    fn render_small(&self, today: &Today) -> UiNode {
        match self.style {
            Style::MonthGrid => {
                let header = self.header(
                    title(month_name(today.date.month)),
                    self.note().map(str::to_string),
                );
                self.compact_month(today, header)
            }
            Style::LunarFocus => card(0.0, vec![self.focus_column(today)]),
            Style::AppleSplit | Style::LunarVertical => {
                let next = self
                    .small_next_event(today)
                    .or_else(|| self.sign_in_hint(today))
                    .or_else(|| self.status(today).map(|status| caption(status.short())));
                let mut children = vec![
                    self.weekday_header(today),
                    day_node(today, if next.is_some() { 36.0 } else { 48.0 }),
                ];
                // 月份緊接日期，行程自成一段貼底；沒有行程時月份貼底
                let month = self.quiet_caption(self.month_and_lunar(today));
                if let Some(next) = next {
                    children.extend([month, UiNode::Spacer, next]);
                } else {
                    children.extend([UiNode::Spacer, month]);
                }
                card(0.0, children)
            }
        }
    }

    /// 農曆焦點的一欄：星期與日期在上，農曆與年月貼底。
    fn focus_column(&self, today: &Today) -> UiNode {
        let mut children = vec![
            self.weekday_header(today),
            day_node(today, 48.0),
            UiNode::Spacer,
        ];
        children.extend(
            self.lunar_short(today)
                .map(|lunar| Self::moon_line(&lunar, 15.0)),
        );
        children.push(self.quiet_caption(year_month(today)));
        vstack(0.0, children)
    }

    /// 2×2 的下一筆行程：色條 + 標題 + 開始時間。
    fn small_next_event(&self, today: &Today) -> Option<UiNode> {
        let row = self.next_event(today)?;
        let when = row.start_label(today.date.epoch_day);
        let title = fit(&row.title, SMALL_TITLE_UNITS);
        Some(event_node(row, SMALL_HOST_UNITS, title, when))
    }

    // ---- 4×2 ----

    fn render_medium(&self, today: &Today) -> UiNode {
        match self.style {
            Style::MonthGrid => self.compact_month(today, self.month_header(today)),
            Style::LunarFocus => {
                let day = today.date.epoch_day;
                let mut right = self.notice(today, PANEL_FOCUS);
                let events = self.listed(today);
                // 高度共約五行小字；一筆行程佔兩行
                let spare = 5_usize.saturating_sub(right.len() + 2 * events.len());
                right.extend(
                    events
                        .into_iter()
                        .take(PANEL_FOCUS.max_rows)
                        .map(|row| event_row(row, day, PANEL_FOCUS)),
                );
                right.extend(
                    self.occasions(today, spare)
                        .iter()
                        .map(|moment| moment_tiny(moment, day)),
                );
                card_row(
                    14.0,
                    vec![
                        self.focus_column(today).with_width(FOCUS_COLUMN_DIP),
                        vstack(CARD_GAP_COMPACT_DIP, right).with_flex_share(1.0),
                    ],
                )
            }
            Style::AppleSplit | Style::LunarVertical => {
                let mut left = vec![
                    self.weekday_header(today),
                    day_node(today, 44.0),
                    UiNode::Spacer,
                    subtitle(month_name(today.date.month)),
                ];
                left.extend(
                    self.note()
                        .map(str::to_string)
                        .or_else(|| self.lunar_short(today))
                        .map(caption),
                );
                // 這一欄很窄：較長的提示不畫色條才放得下
                left.extend(self.sign_in_hint(today).map(|hint| {
                    if self.sign_in_available {
                        hint
                    } else {
                        caption(NOT_LINKED_LABEL)
                    }
                }));
                left.extend(self.status(today).map(|status| caption(status.short())));
                // 右欄優先放今明兩天的行程；沒有時放整個月的月曆
                let near = self.account.fresh_message(today.unix_secs).is_some()
                    || self
                        .upcoming(today)
                        .first()
                        .is_some_and(|row| row.day <= today.date.epoch_day + 1);
                let right = match self.agenda(today, PANEL_MEDIUM).filter(|_| near) {
                    Some(rows) => vstack(CARD_GAP_COMPACT_DIP, rows),
                    None => vstack(0.0, vec![self.compact_grid(today)]),
                };
                card_row(
                    14.0,
                    vec![
                        vstack(0.0, left).with_width(DATE_COLUMN_DIP),
                        right.with_flex_share(1.0),
                    ],
                )
            }
        }
    }

    /// `2026 年 12 月 · 丙午馬年`（關閉農曆時只有年月）。
    fn year_month_and_ganzhi(&self, today: &Today) -> String {
        self.ganzhi_year(today).map_or_else(
            || year_month(today),
            |year| format!("{} · {year}", year_month(today)),
        )
    }

    /// `丙午馬年`。
    fn ganzhi_year(&self, today: &Today) -> Option<String> {
        self.lunar_full(today)?
            .split(' ')
            .next()
            .map(str::to_string)
    }

    // ---- 1×2 與 2×1 ----

    /// 今天前後的這一週：`(星期, 日期)`，由每週起始日開始。有行程的日子用圓點標出。
    fn this_week(&self, today: &Today) -> Vec<(&'static str, UiNode)> {
        let headers = if self.start_monday {
            ["一", "二", "三", "四", "五", "六", "日"]
        } else {
            ["日", "一", "二", "三", "四", "五", "六"]
        };
        let monday_based = deskkit_sdk::time::weekday_from_days(today.date.epoch_day);
        let column = if self.start_monday {
            monday_based
        } else {
            (monday_based + 1) % 7
        };
        let first = today.date.epoch_day - i64::from(column);
        headers
            .into_iter()
            .zip(first..)
            .enumerate()
            .map(|(column, (header, epoch_day))| {
                let (_, _, day) = civil_from_days(epoch_day);
                let cell = if epoch_day == today.date.epoch_day {
                    text(
                        format!("[today] {day}"),
                        FONT_BODY_MIN_DIP,
                        600,
                        SemanticColor::Danger,
                    )
                } else {
                    let marked = self.show_events && self.events.has_mark(epoch_day);
                    let color = if self.is_weekend_column(column) {
                        SemanticColor::Secondary
                    } else {
                        SemanticColor::Primary
                    };
                    let tag = if marked { "[dot]" } else { "[center]" };
                    text(format!("{tag} {day}"), FONT_BODY_MIN_DIP, 500, color)
                };
                (header, cell)
            })
            .collect()
    }

    fn week_letter(letter: &str) -> UiNode {
        text(
            format!("[center] {letter}"),
            FONT_SECONDARY_MIN_DIP,
            600,
            SemanticColor::Secondary,
        )
    }

    /// 直條：星期、日期，下方是下一筆行程、狀態或農曆。
    fn render_narrow(&self, today: &Today) -> UiNode {
        if self.style == Style::MonthGrid {
            // 一個月放不進 52 DIP：改為這一週，一天一列
            let children = self
                .this_week(today)
                .into_iter()
                .flat_map(|(letter, day)| [Self::week_letter(letter), day])
                .collect();
            return slim_fill(
                0.0,
                vec![UiNode::Grid {
                    columns: 2,
                    gap: 0.0,
                    padding: 0.0,
                    children,
                }],
            );
        }
        let mut children = vec![
            centered(
                weekday_text(today.date.epoch_day),
                FONT_BODY_MIN_DIP,
                600,
                SemanticColor::Danger,
            ),
            centered(
                &today.date.day.to_string(),
                36.0,
                400,
                SemanticColor::Primary,
            ),
        ];
        let month = centered_caption(month_name(today.date.month));
        if self.style == Style::LunarFocus {
            children.push(UiNode::Spacer);
            let Some(lunar) = self.lunar_short(today) else {
                children.push(month);
                children.push(centered_caption(&today.date.year.to_string()));
                return slim_card(0.0, children);
            };
            children.push(centered_row(
                0.0,
                vec![text("[moon]", 16.0, 500, SemanticColor::Primary)],
            ));
            children.extend(
                split_after_month(&lunar)
                    .into_iter()
                    .map(|part| centered(part, 15.0, 600, SemanticColor::Primary)),
            );
            return slim_card(0.0, children);
        }
        children.push(month);
        if let Some(row) = self.next_event(today) {
            children.push(UiNode::Spacer);
            children.push(centered(
                &row.title,
                FONT_SECONDARY_MIN_DIP,
                600,
                SemanticColor::Primary,
            ));
            children.push(centered(
                &row.tiny_label(today.date.epoch_day),
                FONT_SECONDARY_MIN_DIP,
                600,
                row.color(),
            ));
            return slim_card(0.0, children);
        }
        let lunar = self.lunar_short(today);
        if let Some(label) = self.sign_in_label(today) {
            // 五、六個字分成兩行：「請登入」「帳號」、「未連結」「行事曆」
            children.push(UiNode::Spacer);
            children.extend(split_at_char(label, 3).into_iter().map(centered_caption));
        } else {
            children.extend(lunar.as_deref().map(centered_caption));
            if let Some(status) = self.status(today) {
                children.push(UiNode::Spacer);
                children.push(centered_caption(status.short()));
            }
        }
        slim_card(0.0, children)
    }

    /// 橫條：左為星期與日期，右為下一筆行程、狀態或農曆。
    fn render_short(&self, today: &Today) -> UiNode {
        if self.style == Style::MonthGrid {
            let (letters, days): (Vec<_>, Vec<_>) = self
                .this_week(today)
                .into_iter()
                .map(|(letter, day)| (Self::week_letter(letter), day))
                .unzip();
            return slim_fill(
                0.0,
                vec![UiNode::Grid {
                    columns: 7,
                    gap: 0.0,
                    padding: 0.0,
                    children: letters.into_iter().chain(days).collect(),
                }],
            );
        }
        let date = |size: f32| {
            vstack(
                0.0,
                vec![
                    text(
                        weekday_text(today.date.epoch_day),
                        FONT_SECONDARY_MIN_DIP,
                        600,
                        SemanticColor::Danger,
                    ),
                    day_node(today, size),
                ],
            )
            .with_width(SLIM_DATE_COLUMN_DIP)
        };
        let month = month_name(today.date.month);
        let right = if self.style == Style::LunarFocus {
            self.lunar_short(today).map_or_else(
                || vec![text(month, 15.0, 600, SemanticColor::Primary)],
                |lunar| {
                    let mut lines = vec![Self::moon_line(&lunar, 15.0)];
                    lines.extend(self.ganzhi_year(today).map(caption));
                    lines
                },
            )
        } else if let Some(message) = self
            .account
            .fresh_message(today.unix_secs)
            .filter(|_| self.show_events)
        {
            wrap(message, SHORT_MESSAGE_UNITS, 3)
                .into_iter()
                .map(caption)
                .collect()
        } else if let Some(row) = self.next_event(today) {
            vec![narrow_event(
                row,
                SHORT_HOST_UNITS,
                row.start_label(today.date.epoch_day),
            )]
        } else {
            let mut lines = vec![text(month, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary)];
            lines.extend(self.lunar_short(today).map(caption));
            lines.extend(self.short_status(today).map(caption));
            lines
        };
        UiNode::HStack {
            gap: 10.0,
            padding: deskkit_sdk::CARD_PADDING_SLIM_DIP,
            children: vec![date(27.0), middle_column(0.0, right).with_flex_share(1.0)],
        }
    }

    /// 最近的一筆行程；正在顯示帳號訊息或隱藏行程時為 `None`。
    fn next_event(&self, today: &Today) -> Option<&EventRow> {
        if !self.show_events || self.account.fresh_message(today.unix_secs).is_some() {
            return None;
        }
        self.upcoming(today).first().copied()
    }

    // ---- 2×4 ----

    /// 高型：標題列、日期或月曆，下方是行程清單。
    fn render_tall(&self, today: &Today) -> UiNode {
        let rows = |max: usize| -> Vec<UiNode> {
            if !self.show_events {
                return Vec::new();
            }
            if let Some(message) = self.account.fresh_message(today.unix_secs) {
                return wrap(message, TALL_MESSAGE_UNITS, 3)
                    .into_iter()
                    .map(caption)
                    .collect();
            }
            self.upcoming(today)
                .into_iter()
                .take(max)
                .map(|row| {
                    narrow_event(row, SMALL_HOST_UNITS, row.time_label(today.date.epoch_day))
                })
                .collect()
        };
        match self.style {
            Style::MonthGrid => {
                let mut children = vec![
                    self.header(
                        title(month_name(today.date.month)),
                        self.note().map(str::to_string),
                    ),
                    self.compact_grid(today),
                    UiNode::divider(),
                ];
                let events = rows(3);
                if events.is_empty() {
                    let weekday = weekday_text(today.date.epoch_day);
                    children.push(text(
                        self.lunar_short(today).map_or_else(
                            || weekday.to_string(),
                            |lunar| format!("{weekday} · {lunar}"),
                        ),
                        FONT_BODY_MIN_DIP,
                        600,
                        SemanticColor::Primary,
                    ));
                    children.push(caption(
                        self.short_status(today)
                            .map_or_else(|| day_of_year(today), str::to_string),
                    ));
                }
                children.extend(events);
                card(CARD_GAP_COMPACT_DIP, children)
            }
            Style::LunarFocus => {
                let mut top = vec![self.weekday_header(today), day_node(today, 54.0)];
                top.extend(
                    self.lunar_short(today)
                        .map(|lunar| Self::moon_line(&lunar, 20.0)),
                );
                top.push(self.quiet_caption(year_month(today)));
                top.extend(self.ganzhi_year(today).map(caption));
                let mut children = vec![vstack(0.0, top), UiNode::Spacer, UiNode::divider()];
                let events = rows(3);
                if events.is_empty() {
                    let day = today.date.epoch_day;
                    children.extend(self.short_status(today).map(caption));
                    children.extend(
                        self.occasions(today, 4)
                            .iter()
                            .map(|moment| moment_tiny(moment, day)),
                    );
                }
                children.extend(events);
                card(CARD_GAP_COMPACT_DIP, children)
            }
            Style::AppleSplit | Style::LunarVertical => {
                let events = rows(4);
                let many = events.len() > 2;
                let mut children = vec![
                    vstack(
                        0.0,
                        vec![
                            self.weekday_header(today),
                            day_node(today, if many { 56.0 } else { 40.0 }),
                            self.quiet_caption(self.month_and_lunar(today)),
                        ],
                    ),
                    UiNode::divider(),
                ];
                if events.is_empty() {
                    children.extend(
                        self.sign_in_hint(today)
                            .or_else(|| self.status(today).map(|s| caption(s.short()))),
                    );
                }
                children.extend(events);
                // 行程少時下方放得下整個月；多時留給行程
                children.push(if many {
                    UiNode::Spacer
                } else {
                    self.compact_grid(today)
                });
                card(CARD_GAP_COMPACT_DIP, children)
            }
        }
    }
}

/// 渲染當下的本機日期。
#[derive(Debug, Clone, Copy)]
struct Today {
    date: LocalDateTime,
    minute: u16,
    unix_secs: i64,
    now_ms: u64,
}

impl Today {
    fn at(env: Env) -> Self {
        let date = LocalDateTime::from_unix_ms(env.now_ms, env.offset_minutes);
        Self {
            date,
            minute: u16::try_from(date.hour * 60 + date.minute).unwrap_or(0),
            unix_secs: i64::try_from(env.now_ms / 1_000).unwrap_or(0),
            now_ms: env.now_ms,
        }
    }
}

fn month_name(month: u32) -> &'static str {
    let index = usize::try_from(month.saturating_sub(1)).unwrap_or(0);
    MONTH_NAMES[index.min(11)]
}

fn year_month(today: &Today) -> String {
    format!("{} 年 {} 月", today.date.year, today.date.month)
}

fn day_of_year(today: &Today) -> String {
    format!("今年第 {} 天", today.date.day_of_year())
}

/// 今日焦點：紅色星期。
fn weekday_node(today: &Today) -> UiNode {
    text(
        weekday_text(today.date.epoch_day),
        FONT_BODY_MIN_DIP,
        600,
        SemanticColor::Danger,
    )
}

/// 今日焦點：大日期。
fn day_node(today: &Today, size: f32) -> UiNode {
    text(
        today.date.day.to_string(),
        size,
        400,
        SemanticColor::Primary,
    )
}

/// 農曆日在「月」字後分成兩行：「冬月」「十六」。
fn split_after_month(lunar: &str) -> Vec<&str> {
    match lunar.find('月') {
        Some(at) => {
            let (month, day) = lunar.split_at(at + '月'.len_utf8());
            vec![month, day]
        }
        None => vec![lunar],
    }
}

/// 在第 `count` 個字後分成兩行。
fn split_at_char(text: &str, count: usize) -> Vec<&str> {
    let at = text
        .char_indices()
        .nth(count)
        .map_or(text.len(), |(at, _)| at);
    let (head, tail) = text.split_at(at);
    vec![head, tail]
}

/// 點行程時的動作；沒有連結時為 `None`。
fn open_action(row: &EventRow) -> Option<String> {
    row.host()?;
    Some(format!(
        "{OPEN_PREFIX}{:016x}",
        mix(0xcbf2_9ce4_8422_2325, &row.link)
    ))
}

/// 有連結的行程整列可以點；沒有連結，或這一列寫不下（`units`）是哪個網站時維持原樣。
fn opens(row: &EventRow, units: u32, node: UiNode) -> UiNode {
    let shown = row.host().and_then(|host| fit_host(host, units));
    match open_action(row).filter(|_| shown.is_some()) {
        Some(action) => node.clickable(action),
        None => node,
    }
}

/// 窄欄的行程列：標題與時間填滿色條右側，放不下時由版面引擎省略。
fn narrow_event(row: &EventRow, host_units: u32, detail: String) -> UiNode {
    let (name, detail) = match row.press_text(host_units) {
        Some((label, host)) => (label.to_string(), host),
        None => (row.title.clone(), detail),
    };
    let line = hstack(
        8.0,
        vec![
            text("[bar]", EVENT_BAR_DIP, 400, row.color()),
            vstack(
                0.0,
                vec![
                    flexible_text(name, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary),
                    flexible_text(
                        detail,
                        FONT_SECONDARY_MIN_DIP,
                        500,
                        SemanticColor::Secondary,
                    ),
                ],
            )
            .with_flex_share(1.0),
        ],
    );
    opens(row, host_units, line)
}

fn event_row(row: &EventRow, today: i64, spec: PanelSpec) -> UiNode {
    let mut detail = row.time_label(today);
    if !row.location.is_empty() {
        detail.push_str(" · ");
        detail.push_str(&row.location);
    }
    event_node(
        row,
        spec.detail_units,
        fit(&row.title, spec.title_units),
        fit(&detail, spec.detail_units),
    )
}

/// 來源色條 + 標題 + 時間（地點）；點過之後暫時改為說明與網域。
fn event_node(row: &EventRow, host_units: u32, name: String, detail: String) -> UiNode {
    let (name, detail) = match row.press_text(host_units) {
        Some((label, host)) => (label.to_string(), host),
        None => (name, detail),
    };
    let line = hstack(
        8.0,
        vec![
            text("[bar]", EVENT_BAR_DIP, 400, row.color()),
            vstack(
                0.0,
                vec![
                    flexible_text(name, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary),
                    flexible_text(
                        detail,
                        FONT_SECONDARY_MIN_DIP,
                        500,
                        SemanticColor::Secondary,
                    ),
                ],
            ),
        ],
    );
    opens(row, host_units, line)
}
