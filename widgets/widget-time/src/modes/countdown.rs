//! 倒數日模式：距離重要日子還有幾天；日子過了則改為正數的紀念日。
//!
//! 未設定日期時倒數到下一個元旦。一般風格每天只重繪一次，「天時分」每分鐘一次。
//!
//! 使用者設定了日期時，請宿主在那天當地 09:00 提醒（排程 id [`TARGET_DAY_NOTIFICATION_ID`]，
//! 每年重複的日子加上年份）。設定當下已過 09:00 就不提醒；重新載入時今天那一則已過 09:00
//! 則留給宿主補發，不取消也不覆寫。
//!
//! 設定簽章與「已提醒過的目標日」存在宿主的隔離 KV（[`REMINDER_STATE_KV_KEY`]）：未載入時設定
//! 被改過，重新載入會清掉過時的提醒；已提醒過的那一天，時區往西移也不會再提醒一次。
//! 切換到其他模式時由 `lib.rs` 清掉排程與這份狀態。

mod large;

use deskkit_sdk::time::{
    LocalDateTime, civil_from_days, config_pairs, days_from_civil, days_in_month, parse_date,
};
use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_GAP_TIGHT_DIP, CARD_PADDING_SLIM_DIP, ClickAction, ConfigMemory,
    FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, Notification, SemanticColor, UiNode, Urgency,
    WidgetSize, host_cancel_all_notifications, host_kv_set, host_schedule_notification,
};

use crate::almanac::{moment_tiny, parse_moments};
use crate::shared::{
    Env, baseline_pad, caption, card, card_row, centered, centered_caption, centered_row,
    flexible_text, hstack, is_on, middle_column, slim_card, subtitle, text, title, vstack,
    weekday_text,
};

/// 目標日提醒的排程 id。
const TARGET_DAY_NOTIFICATION_ID: &str = "target-day";
/// 提醒狀態（格式版本、已提醒過的目標日、設定簽章）在宿主 KV 的鍵。
pub(crate) const REMINDER_STATE_KV_KEY: &str = "reminder_state";
/// 提醒狀態的格式版本。
const REMINDER_STATE_VERSION: &str = "1";
/// 目標日當地幾點提醒。
const REMIND_HOUR: i64 = 9;
/// 目標日提醒逾時多久後不再補發（秒）：當天之內開機都還會提醒。
const TARGET_DAY_EXPIRES_SECS: u32 = 86_400;

/// 可被卡片動作改變的設定鍵（見 [`ConfigMemory`]）。
const ACTION_MIRRORED_KEYS: &[&str] = &["countdown_display_style"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    /// 大字天數
    Days,
    /// 圓環（已過比例）
    Ring,
    /// 天、時、分
    Precise,
}

/// 相對於今天的目標狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Target {
    /// 目標日（由 UNIX Epoch 起算的當地天數）
    epoch_day: i64,
    /// 目標日減今天的天數（負值表示已經過去）
    days_left: i64,
    /// 距離目標日 00:00 的剩餘分鐘數（已過去則為 0）
    minutes_left: i64,
}

/// 倒數日模式的狀態。
#[derive(Debug)]
pub(crate) struct Countdown {
    memory: ConfigMemory,
    title: String,
    target_day: Option<i64>,
    /// 大尺寸另外列出的日子：`(名稱, 日期)`
    more_days: Vec<(String, i64)>,
    repeat_yearly: bool,
    /// 使用者填了日期但無法解析
    date_invalid: bool,
    style: Style,
    offset_minutes: i32,
    last_signature: Option<(i64, i64)>,
    /// 已向宿主預約的提醒
    scheduled: Option<Reminder>,
    /// `scheduled` 與宿主保存的提醒是否一致
    reminder_sync: ReminderSync,
    /// 已經提醒過（或交給宿主補發）的目標日；不再預約同一天
    last_passed_day: Option<i64>,
    /// 最後一次寫進宿主 KV 的提醒狀態
    persisted_state: Option<String>,
}

/// 一則向宿主預約的目標日提醒。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reminder {
    id: String,
    at_ms: u64,
    title: String,
    /// 目標日（由 UNIX Epoch 起算的當地天數）
    day: i64,
}

/// 提醒與宿主的對齊狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReminderSync {
    /// 已對齊
    Synced,
    /// 剛載入（開機、重新啟動）：宿主可能保存著今天待補發的提醒
    Reloaded,
    /// 使用者改了與提醒有關的設定（日期、名稱、每年重複、時區）
    Changed,
}

impl Default for Countdown {
    fn default() -> Self {
        Self {
            memory: ConfigMemory::default(),
            title: String::new(),
            target_day: None,
            more_days: Vec::new(),
            repeat_yearly: false,
            date_invalid: false,
            style: Style::Days,
            offset_minutes: 8 * 60,
            last_signature: None,
            scheduled: None,
            reminder_sync: ReminderSync::Reloaded,
            last_passed_day: None,
            persisted_state: None,
        }
    }
}

impl Countdown {
    pub(crate) fn configure(&mut self, config: &str, offset_minutes: i32) {
        let before = self.reminder_settings();
        self.offset_minutes = offset_minutes;
        let config = self.memory.changed_only(config, ACTION_MIRRORED_KEYS);
        for (key, value) in config_pairs(&config) {
            match key {
                "title" => self.title = value.trim().to_string(),
                "target_date" => {
                    // 留空是「未設定」（倒數到元旦）；填了卻解析不出來才是錯誤
                    self.target_day = parse_date(value);
                    self.date_invalid = self.target_day.is_none() && !value.trim().is_empty();
                }
                "more_dates" => self.more_days = parse_moments(value),
                "repeat_yearly" => self.repeat_yearly = is_on(value),
                "countdown_display_style" => {
                    self.style = match value {
                        "ring" => Style::Ring,
                        "precise" => Style::Precise,
                        _ => Style::Days,
                    };
                }
                _ => {}
            }
        }
        if self.reminder_settings() != before {
            self.reminder_sync = ReminderSync::Changed;
        }
        self.last_signature = None;
    }

    pub(crate) const fn cycle_style(&mut self) -> bool {
        self.style = match self.style {
            Style::Days => Style::Ring,
            Style::Ring => Style::Precise,
            Style::Precise => Style::Days,
        };
        true
    }

    pub(crate) fn wakeup(&mut self, env: Env) -> bool {
        self.sync_reminder(env.now_ms);
        let now = LocalDateTime::from_unix_ms(env.now_ms, env.offset_minutes);
        let target = self.target_at(&now);
        let signature = Some((
            now.epoch_day,
            if self.style == Style::Precise {
                target.minutes_left
            } else {
                target.days_left
            },
        ));
        let changed = self.last_signature != signature;
        self.last_signature = signature;
        changed
    }

    pub(crate) fn render(&self, size: WidgetSize, env: Env) -> UiNode {
        if self.date_invalid {
            return self.render_invalid(size);
        }
        let target = self.target_at(&LocalDateTime::from_unix_ms(env.now_ms, env.offset_minutes));
        match size {
            WidgetSize::Narrow1x2 => self.render_narrow(&target),
            WidgetSize::Short2x1 => self.render_short(&target),
            WidgetSize::Small2x2 => self.render_small(&target),
            WidgetSize::Tall2x4 => self.render_tall(&target),
            WidgetSize::Medium4x2 => self.render_medium(&target),
            WidgetSize::Large4x4 => self.render_large(&target),
            WidgetSize::XLarge6x4 => self.render_xlarge(&target),
        }
    }

    /// 與提醒有關的設定；改變時提醒才需要重新對齊。
    fn reminder_settings(&self) -> (Option<i64>, bool, bool, String, i32) {
        (
            self.target_day,
            self.date_invalid,
            self.repeat_yearly,
            self.title.clone(),
            self.offset_minutes,
        )
    }

    /// 存進 KV 的設定簽章：不含時區（換時區的重新載入交給「已提醒過的目標日」處理）。
    fn reminder_signature(&self) -> String {
        format!(
            "{:?}|{}|{}|{}",
            self.target_day, self.date_invalid, self.repeat_yearly, self.title
        )
    }

    /// 要存進宿主 KV 的提醒狀態：格式版本、已提醒過的目標日、設定簽章（各一行，簽章放最後）。
    fn reminder_state(&self) -> String {
        let passed = self
            .last_passed_day
            .map(|d| d.to_string())
            .unwrap_or_default();
        format!(
            "{REMINDER_STATE_VERSION}\n{passed}\n{}",
            self.reminder_signature()
        )
    }

    /// 載入時還原提醒狀態：簽章與目前設定不同表示未載入時設定被改過，視同設定改變；
    /// 沒有保存的狀態（第一次載入、舊版升級）或格式不認得時當作剛載入。
    pub(crate) fn restore_reminder_state(&mut self, raw: Option<&str>) {
        self.reminder_sync = ReminderSync::Reloaded;
        self.last_passed_day = None;
        self.persisted_state = None;
        let Some(raw) = raw else { return };
        let mut parts = raw.splitn(3, '\n');
        if parts.next() != Some(REMINDER_STATE_VERSION) {
            return;
        }
        self.last_passed_day = parts.next().and_then(|d| d.parse().ok());
        if parts.next() != Some(self.reminder_signature().as_str()) {
            self.reminder_sync = ReminderSync::Changed;
        }
        self.persisted_state = Some(raw.to_string());
    }

    /// 提醒狀態有變才寫進宿主 KV（寫入失敗下次再試）。
    fn persist_reminder_state(&mut self) {
        let state = self.reminder_state();
        if self.persisted_state.as_deref() != Some(state.as_str())
            && host_kv_set(REMINDER_STATE_KV_KEY, &state).is_ok()
        {
            self.persisted_state = Some(state);
        }
    }

    /// 目標日 `epoch_day` 當地 09:00 的 UNIX ms（1970 年以前為 `None`）。
    fn remind_at_ms(&self, epoch_day: i64) -> Option<u64> {
        let secs = epoch_day * 86_400 + REMIND_HOUR * 3_600 - i64::from(self.offset_minutes) * 60;
        u64::try_from(secs).ok().map(|s| s * 1_000)
    }

    /// 今天（含）之後最近一次目標日（未設定或無效日期為 `None`）。
    fn occurrence_from(&self, today: i64) -> Option<i64> {
        let day = self.target_day.filter(|_| !self.date_invalid)?;
        Some(if self.repeat_yearly {
            Self::next_yearly_occurrence(day, today)
        } else {
            day
        })
    }

    /// 今天就是目標日，而且當地 09:00 已過（宿主可能保存著今天待補發的提醒）。
    fn today_reminder_passed(&self, now_ms: u64) -> bool {
        let today = LocalDateTime::from_unix_ms(now_ms, self.offset_minutes).epoch_day;
        self.occurrence_from(today) == Some(today)
            && self.remind_at_ms(today).is_some_and(|at| at <= now_ms)
    }

    /// 某次目標日的排程 id：每年重複的加上年份，今年與明年的提醒互不覆寫。
    fn occurrence_id(&self, day: i64) -> String {
        if self.repeat_yearly {
            format!("{TARGET_DAY_NOTIFICATION_ID}-{}", civil_from_days(day).0)
        } else {
            TARGET_DAY_NOTIFICATION_ID.to_string()
        }
    }

    /// 應該預約的提醒：下一個還沒到、也還沒提醒過的目標日 09:00；
    /// 已過了（或已提醒過）就不提醒，每年重複的改為下一次。
    fn desired_reminder(&self, now_ms: u64) -> Option<Reminder> {
        let today = LocalDateTime::from_unix_ms(now_ms, self.offset_minutes).epoch_day;
        let upcoming = |day: i64| {
            let at = self.remind_at_ms(day)?;
            (at > now_ms && self.last_passed_day != Some(day)).then_some((day, at))
        };
        let first = self.occurrence_from(today)?;
        let (day, at) = match upcoming(first) {
            Some(found) => found,
            None if self.repeat_yearly => upcoming(self.occurrence_from(first + 1)?)?,
            None => return None,
        };
        Some(Reminder {
            id: self.occurrence_id(day),
            at_ms: at,
            title: self.reminder().title,
            day,
        })
    }

    /// 目標日提醒的內容。
    fn reminder(&self) -> Notification {
        Notification {
            title: format!("{}就是今天", self.display_title()),
            body: "你倒數的日子到了。".to_string(),
            urgency: Urgency::Normal,
            on_click: ClickAction::RevealWidget,
            expires_after_secs: Some(TARGET_DAY_EXPIRES_SECS),
        }
    }

    /// 讓宿主保存的提醒與目前設定一致（只在需要時跨越沙盒邊界）。
    ///
    /// - 使用者改了設定：清掉舊的提醒再預約新的；設定當下今天的 09:00 已過就不補發。
    /// - 剛載入：今天就是目標日且 09:00 已過時，不動宿主保存的提醒（由宿主在逾時前補發一次）；
    ///   其他情況清掉可能過時的提醒（例如小工具未載入時改了日期）再預約。
    /// - 已對齊後跨日：只預約新的一則，不取消舊的（舊的已到期，宿主正在或已經送出）。
    ///
    /// 時間已到的提醒記為「已提醒過的目標日」，之後不再預約同一天（時區往西移也一樣）。
    fn sync_reminder(&mut self, now_ms: u64) {
        if let Some(passed) = self.scheduled.as_ref().filter(|r| r.at_ms <= now_ms) {
            self.last_passed_day = Some(passed.day);
        }
        let clear_first = match self.reminder_sync {
            ReminderSync::Synced => false,
            ReminderSync::Reloaded if self.today_reminder_passed(now_ms) => {
                // 宿主保存的今天那一則留給宿主補發
                self.last_passed_day =
                    Some(LocalDateTime::from_unix_ms(now_ms, self.offset_minutes).epoch_day);
                false
            }
            ReminderSync::Changed | ReminderSync::Reloaded => true,
        };
        let desired = self.desired_reminder(now_ms);
        if self.reminder_sync != ReminderSync::Synced || self.scheduled != desired {
            if clear_first {
                host_cancel_all_notifications();
            }
            if let Some(r) = &desired {
                if host_schedule_notification(&r.id, r.at_ms, &self.reminder()).is_err() {
                    return;
                }
            }
            self.scheduled = desired;
            self.reminder_sync = ReminderSync::Synced;
        }
        self.persist_reminder_state();
    }

    /// 每年重複的日子：回傳今天（含）之後最近的一次。2 月 29 日於平年落在 2 月 28 日。
    fn next_yearly_occurrence(day: i64, today: i64) -> i64 {
        let (_, month, dom) = civil_from_days(day);
        let (this_year, _, _) = civil_from_days(today);
        let in_year = |year: i64| days_from_civil(year, month, dom.min(days_in_month(year, month)));
        let candidate = in_year(this_year);
        if candidate >= today {
            candidate
        } else {
            in_year(this_year + 1)
        }
    }

    fn target_at(&self, now: &LocalDateTime) -> Target {
        let today = now.epoch_day;
        let epoch_day = match self.target_day {
            Some(day) if self.repeat_yearly => Self::next_yearly_occurrence(day, today),
            Some(day) => day,
            // 未設定日期：倒數到下一個元旦
            None => days_from_civil(now.year + 1, 1, 1),
        };
        let days_left = epoch_day - today;
        Target {
            epoch_day,
            days_left,
            minutes_left: (days_left * 1_440 - i64::from(now.hour * 60 + now.minute)).max(0),
        }
    }

    fn display_title(&self) -> &str {
        if !self.title.is_empty() {
            &self.title
        } else if self.target_day.is_none() {
            "新年"
        } else {
            "倒數日"
        }
    }

    /// 目標日期（每年重複的日子另註「每年」）。
    fn date_text(&self, target: &Target) -> String {
        let date = full_date(target.epoch_day);
        if self.repeat_yearly && self.target_day.is_some() {
            format!("{date} · 每年")
        } else {
            date
        }
    }

    /// 焦點數字與單位。「天時分」的焦點是完整天數，與下一行的時分相加才是剩餘時間。
    fn headline(&self, target: &Target) -> (String, &'static str) {
        match target.days_left {
            0 => ("今天".to_string(), ""),
            d if d > 0 && self.style == Style::Precise => {
                let days = target.minutes_left / 1_440;
                if days > 0 {
                    (days.to_string(), "天")
                } else {
                    ((target.minutes_left / 60).to_string(), "小時")
                }
            }
            d if d > 0 => (d.to_string(), "天後"),
            d => ((-d).to_string(), "天前"),
        }
    }

    /// 「天時分」風格焦點數字之外的餘數（例如 `4 時 4 分`）；目標已到或已過時回傳 `None`。
    fn precise_remainder(target: &Target) -> Option<String> {
        if target.days_left <= 0 {
            return None;
        }
        let hours = target.minutes_left % 1_440 / 60;
        let minutes = target.minutes_left % 60;
        Some(if target.minutes_left >= 1_440 {
            format!("{hours} 時 {minutes} 分")
        } else {
            format!("{minutes} 分")
        })
    }

    /// 進度的起算日：目標日前一年的同月同日（2 月 29 日於平年落在 2 月 28 日）。
    fn span_start(target: &Target) -> i64 {
        let (year, month, day) = civil_from_days(target.epoch_day);
        days_from_civil(year - 1, month, day.min(days_in_month(year - 1, month)))
    }

    /// 已過比例，越接近越滿（`0.0` 為一年以前，`1.0` 為目標日 00:00 起）。
    ///
    /// 全程固定為「上一個同月同日到目標日」的一年，使用者不需要設定任何東西。
    fn elapsed_ratio(target: &Target) -> f32 {
        if target.days_left <= 0 {
            return 1.0;
        }
        let span_minutes = (target.epoch_day - Self::span_start(target)).max(1) * 1_440;
        #[allow(clippy::cast_precision_loss)]
        let remaining = target.minutes_left as f32 / span_minutes as f32;
        (1.0 - remaining).clamp(0.0, 1.0)
    }

    /// 這一年的進度走到一半：還有一年以上（還沒開始）、當天與過去都沒有進度可畫。
    fn has_progress(target: &Target) -> bool {
        target.days_left > 0 && Self::elapsed_days(target) > 0
    }

    /// 畫圓環：還有一年以上時圓環是空的，改用數字的版面。
    fn is_ring(&self, target: &Target) -> bool {
        self.style == Style::Ring && (target.days_left <= 0 || Self::has_progress(target))
    }

    /// `已過 94%`；日子還沒到就不寫 100%。
    fn elapsed_text(target: &Target) -> String {
        let percent = (Self::elapsed_ratio(target) * 100.0).round().min(99.0);
        format!("已過 {percent:.0}%")
    }

    /// 沒有進度時的一句說明：換算成週，不到一週則是下一個週年。
    fn first_fact(target: &Target) -> String {
        let skip = usize::from(target.days_left != 0 && target.days_left.abs() < 7);
        Self::facts(target)
            .into_iter()
            .nth(skip)
            .map(|(label, value)| format!("{label} {value}"))
            .unwrap_or_default()
    }

    /// 窄欄的進度：進度條與「已過 94%」；沒有進度時是一句換算。
    fn progress_note(target: &Target) -> Vec<UiNode> {
        if Self::has_progress(target) {
            vec![Self::bar_node(target), caption(Self::elapsed_text(target))]
        } else {
            vec![caption(Self::first_fact(target))]
        }
    }

    // ---- 積木 ----

    fn title_node(&self) -> UiNode {
        title(self.display_title())
    }

    /// 名稱在左、目標日期在右。
    fn header(&self, target: &Target) -> UiNode {
        hstack(
            CARD_GAP_COMPACT_DIP,
            vec![
                self.title_node(),
                UiNode::Spacer,
                subtitle(self.date_text(target)),
            ],
        )
    }

    /// 焦點數字與單位；`width` 為可用寬度，天數位數多時（紀念日可達五位數）字級自動縮小。
    fn headline_node(&self, target: &Target, size: f32, width: f32) -> UiNode {
        let (number, unit) = self.headline(target);
        let size = fit_digits(
            size,
            number.chars().count(),
            width - 6.0 - 2.0 * unit_size(size),
        );
        let today = target.days_left == 0;
        let number = text(
            number,
            // 「今天」是文字而非數字，略小一級才不會壓過標題
            if today { size * 0.8 } else { size },
            500,
            if today {
                SemanticColor::Accent
            } else {
                SemanticColor::Primary
            },
        );
        if unit.is_empty() {
            return number;
        }
        // 橫列只能垂直置中：單位上方墊一個空白文字，把單位推到數字的基線
        let unit_size = unit_size(size);
        hstack(
            6.0,
            vec![
                number,
                vstack(
                    0.0,
                    vec![
                        UiNode::caption("", baseline_pad(size, unit_size), false),
                        UiNode::caption(unit, unit_size, false),
                    ],
                ),
                UiNode::Spacer,
            ],
        )
    }

    /// 圓環與進度條一樣畫已過比例：中央是剩餘天數與單位，圓弧隨日子接近而填滿。
    fn ring_node(&self, target: &Target) -> UiNode {
        let (number, unit) = self.headline(target);
        UiNode::RingGauge {
            label: String::new(),
            ratio: Self::elapsed_ratio(target),
            // 引擎把空白後面的字畫成數字下方的小字單位
            value_text: format!("{number} {unit}").trim_end().to_string(),
            color: SemanticColor::Accent,
        }
    }

    fn bar_node(target: &Target) -> UiNode {
        UiNode::ProgressBar {
            label: String::new(),
            ratio: Self::elapsed_ratio(target),
            value_text: String::new(),
            color: SemanticColor::Accent,
        }
    }

    /// 起算日到今天的天數（尚未到起算日時為 0）。
    fn elapsed_days(target: &Target) -> i64 {
        (target.epoch_day - target.days_left - Self::span_start(target)).max(0)
    }

    /// 進度條兩端的說明：起算日與已過百分比。
    fn elapsed_row(target: &Target) -> UiNode {
        hstack(
            CARD_GAP_COMPACT_DIP,
            vec![
                caption(format!("{} 起", short_date(Self::span_start(target)))),
                UiNode::Spacer,
                caption(Self::elapsed_text(target)),
            ],
        )
    }

    /// 「天時分」的餘數；其他風格為 `None`。
    fn remainder(&self, target: &Target) -> Option<String> {
        (self.style == Style::Precise)
            .then(|| Self::precise_remainder(target))
            .flatten()
    }

    // ---- 版面 ----

    /// 日期填了卻無法解析：明說哪裡不對，不拿別的日子的數字頂替。
    fn render_invalid(&self, size: WidgetSize) -> UiNode {
        if size == WidgetSize::Narrow1x2 {
            return slim_card(
                CARD_GAP_TIGHT_DIP,
                vec![
                    centered_row(
                        0.0,
                        vec![text("[hourglass]", 20.0, 500, SemanticColor::Secondary)],
                    ),
                    centered(
                        "日期格式",
                        FONT_SECONDARY_MIN_DIP,
                        600,
                        SemanticColor::Primary,
                    ),
                    centered(
                        "不正確",
                        FONT_SECONDARY_MIN_DIP,
                        600,
                        SemanticColor::Primary,
                    ),
                ],
            );
        }
        if size == WidgetSize::Short2x1 {
            return slim_card(
                2.0,
                vec![
                    text(
                        "日期格式不正確",
                        FONT_BODY_MIN_DIP,
                        600,
                        SemanticColor::Primary,
                    ),
                    caption("請用 2027-03-15 格式"),
                ],
            );
        }
        card(
            CARD_GAP_TIGHT_DIP,
            vec![
                self.title_node(),
                UiNode::Spacer,
                text("日期格式不正確", 15.0, 600, SemanticColor::Primary),
                caption("請用 2027-03-15 格式"),
            ],
        )
    }

    /// 窄卡的日期：一年內為 `1/1`，更久以前或以後改為 `2060 年`。
    fn tiny_date(target: &Target) -> String {
        let (year, month, day) = civil_from_days(target.epoch_day);
        if target.days_left.abs() < 366 {
            format!("{month}/{day}")
        } else {
            format!("{year} 年")
        }
    }

    /// 直條：名稱、數字、日期各一段，全部置中。
    fn render_narrow(&self, target: &Target) -> UiNode {
        let name = centered(
            self.display_title(),
            FONT_SECONDARY_MIN_DIP,
            600,
            SemanticColor::Secondary,
        );
        let date = centered_caption(&Self::tiny_date(target));
        if self.is_ring(target) {
            let mut children = vec![
                name,
                UiNode::Spacer,
                self.ring_node(target)
                    .with_value_font_size(16.0)
                    .with_width(SLIM_RING_DIP),
            ];
            if Self::has_progress(target) {
                children.push(centered_caption(&Self::elapsed_text(target)));
            }
            children.extend([UiNode::Spacer, date]);
            return slim_card(0.0, children);
        }
        let mut children = vec![name, UiNode::Spacer];
        if self.style == Style::Precise && target.days_left > 0 {
            let (days, rest) = Self::slim_parts(target);
            let shown = if Self::is_long(target) { 0 } else { days };
            // 三位數略縮；單位 12、前後三個間距 9
            let size = fit_digits(20.0, shown.to_string().len(), SLIM_WIDTH_DIP - 21.0);
            let row = |value: i64, unit: &str| {
                centered_row(
                    3.0,
                    vec![
                        text(value.to_string(), size, 600, SemanticColor::Primary),
                        caption(unit),
                    ],
                )
            };
            if Self::is_long(target) {
                // 四位數以上的天數旁邊放不下單位：單位換到下一行
                let days = days.to_string();
                let size = fit_digits(20.0, days.chars().count(), SLIM_WIDTH_DIP);
                children.push(centered(&days, size, 600, SemanticColor::Primary));
                children.push(centered_caption("天"));
            } else {
                children.push(row(days, "天"));
            }
            children.extend(rest.into_iter().map(|(value, unit)| row(value, unit)));
        } else {
            let (number, unit) = self.headline(target);
            if unit.is_empty() {
                children.push(centered(&number, 22.0, 600, SemanticColor::Accent));
            } else {
                let size = fit_digits(36.0, number.chars().count(), SLIM_WIDTH_DIP);
                children.push(centered(&number, size, 500, SemanticColor::Primary));
                children.push(centered_caption(unit));
            }
        }
        children.push(UiNode::Spacer);
        children.push(date);
        slim_card(0.0, children)
    }

    /// 橫條：名稱一行、數字一行；圓環風格為左環右文。
    fn render_short(&self, target: &Target) -> UiNode {
        let name = flexible_text(
            self.display_title(),
            FONT_BODY_MIN_DIP,
            600,
            SemanticColor::Primary,
        );
        let date = caption(Self::tiny_date(target));
        if self.is_ring(target) {
            let mut lines = vec![name, date];
            if Self::has_progress(target) {
                lines.push(caption(Self::elapsed_text(target)));
            }
            return UiNode::HStack {
                gap: 12.0,
                padding: CARD_PADDING_SLIM_DIP,
                children: vec![
                    self.ring_node(target)
                        .with_value_font_size(16.0)
                        .with_width(SLIM_RING_DIP),
                    middle_column(0.0, lines).with_flex_share(1.0),
                ],
            };
        }
        let (number, unit) = self.headline(target);
        let mut row = Vec::with_capacity(4);
        let mut gap = 5.0;
        if self.style == Style::Precise && target.days_left > 0 {
            let (days, rest) = Self::slim_parts(target);
            // 單位要離自己的數字近、離下一個數字遠
            gap = 8.0;
            let digits = days.to_string().len().max(2) + 2 * rest.len();
            let units = if rest.len() > 1 { 66.0 } else { 44.0 };
            let size = fit_digits(20.0, digits, SHORT_WIDTH_DIP - units);
            for (value, unit) in std::iter::once((days, "天")).chain(rest) {
                row.push(hstack(
                    2.0,
                    vec![
                        text(value.to_string(), size, 600, SemanticColor::Primary),
                        caption(unit),
                    ],
                ));
            }
            row.push(UiNode::Spacer);
        } else if unit.is_empty() {
            row.push(text(number, 22.0, 600, SemanticColor::Accent));
            row.push(UiNode::Spacer);
            row.push(date);
        } else {
            let digits = number.chars().count();
            // 四位數以上：旁邊放不下日期，天數與單位要完整
            let size = fit_digits(24.0, digits, SHORT_WIDTH_DIP - 40.0);
            row.push(text(number, size, 600, SemanticColor::Primary));
            row.push(caption(unit));
            row.push(UiNode::Spacer);
            if digits < LONG_DAYS_DIGITS {
                row.push(date);
            }
        }
        slim_card(0.0, vec![name, hstack(gap, row)])
    }

    /// 高型：上方是主要的日子，下方列出接下來的其他日子。
    fn render_tall(&self, target: &Target) -> UiNode {
        let today = target.epoch_day - target.days_left;
        let precise = self.style == Style::Precise && target.days_left > 0;
        let moments = |count: usize| {
            vstack(
                7.0,
                self.moments(target, count)
                    .iter()
                    .map(|moment| moment_tiny(moment, today))
                    .collect(),
            )
        };
        let mut children = vec![vstack(
            0.0,
            vec![self.title_node(), subtitle(full_date(target.epoch_day))],
        )];
        if self.is_ring(target) {
            // 圓環用掉標題與清單之間的全部高度，最寬就是卡寬
            children.push(self.ring_node(target).with_value_font_size(44.0));
            if Self::has_progress(target) {
                children.push(centered_caption(&Self::elapsed_text(target)));
            }
            children.push(UiNode::divider());
            children.push(moments(4));
            return card(CARD_GAP_COMPACT_DIP, children);
        }
        children.push(UiNode::Spacer);
        if precise {
            let digits = target.minutes_left / 1_440;
            let size = fit_digits(34.0, digits.to_string().len(), 128.0 - UNIT_SPACE_DIP);
            for (value, unit) in Self::precise_parts(target) {
                children.push(Self::number_with_unit(value, unit, size));
            }
        } else {
            children.push(self.headline_node(target, 56.0, 128.0));
        }
        children.push(UiNode::Spacer);
        children.extend(Self::progress_note(target));
        children.push(UiNode::divider());
        // 三列數字加上進度條：少一個日子
        children.push(moments(match (precise, Self::has_progress(target)) {
            (true, true) => 2,
            (true, false) => 3,
            (false, _) => 5,
        }));
        card(5.0, children)
    }

    fn render_small(&self, target: &Target) -> UiNode {
        if self.is_ring(target) {
            let mut top = vec![self.title_node(), UiNode::Spacer];
            if Self::has_progress(target) {
                top.push(caption(Self::elapsed_text(target)));
            }
            return card(
                CARD_GAP_TIGHT_DIP,
                vec![hstack(CARD_GAP_COMPACT_DIP, top), self.ring_node(target)],
            );
        }
        let remainder = self.remainder(target);
        // 日期跟著名稱，底部留給進度與它的說明；多一行時分時日期縮短，寫在名稱右邊
        let size = if remainder.is_some() { 34.0 } else { 40.0 };
        let heading = if remainder.is_some() && Self::has_progress(target) {
            let row = vec![
                self.title_node(),
                UiNode::Spacer,
                caption(Self::tiny_date(target)),
            ];
            hstack(CARD_GAP_COMPACT_DIP, row)
        } else {
            let rows = vec![self.title_node(), subtitle(full_date(target.epoch_day))];
            vstack(0.0, rows)
        };
        let mut children = vec![heading, self.headline_node(target, size, 128.0)];
        children.extend(remainder.map(|rest| text(rest, 14.0, 500, SemanticColor::Secondary)));
        children.push(UiNode::Spacer);
        children.extend(Self::progress_note(target));
        card(1.0, children)
    }

    fn render_medium(&self, target: &Target) -> UiNode {
        if self.is_ring(target) {
            let mut right = vec![
                flexible_text(self.display_title(), 17.0, 600, SemanticColor::Primary),
                subtitle(self.date_text(target)),
                UiNode::Spacer,
            ];
            let started = Self::has_progress(target);
            right.push(Self::fact_column(target, if started { 2 } else { 3 }));
            if started {
                right.push(UiNode::Spacer);
                right.push(Self::elapsed_row(target));
            }
            return card_row(
                20.0,
                vec![
                    // 兩欄都是直欄時右欄才會撐滿卡高：名稱貼頂、說明貼底
                    vstack(0.0, vec![self.ring_node(target)]).with_width(128.0),
                    vstack(CARD_GAP_TIGHT_DIP, right).with_flex_share(1.0),
                ],
            );
        }
        let mut children = vec![self.header(target), UiNode::Spacer];
        children.push(if self.style == Style::Precise && target.days_left > 0 {
            // 天、時、分同樣大小，單位接在數字後
            let (widths, size) = Self::part_columns(target, 44.0, 304.0 - 16.0, UNIT_SPACE_DIP);
            hstack(
                CARD_GAP_COMPACT_DIP,
                Self::precise_parts(target)
                    .into_iter()
                    .zip(widths)
                    .map(|((value, unit), width)| {
                        vstack(0.0, vec![Self::number_with_unit(value, unit, size)])
                            .with_width(width)
                    })
                    .collect(),
            )
        } else {
            // 底部是三格換算時比進度條高
            let size = if Self::has_progress(target) {
                48.0
            } else {
                44.0
            };
            self.headline_node(target, size, 304.0)
        });
        if Self::has_progress(target) {
            children.push(Self::bar_node(target));
            children.push(Self::elapsed_row(target));
        } else {
            children.push(UiNode::Spacer);
            children.push(Self::fact_tiles(target));
        }
        card(2.0, children)
    }

    /// 剩餘的天、時、分。
    const fn precise_parts(target: &Target) -> [(i64, &'static str); 3] {
        let left = target.minutes_left;
        [
            (left / 1_440, "天"),
            (left % 1_440 / 60, "時"),
            (left % 60, "分"),
        ]
    }

    /// 天數長到窄卡放不下完整的天、時、分。
    fn is_long(target: &Target) -> bool {
        (target.minutes_left / 1_440).to_string().len() >= LONG_DAYS_DIGITS
    }

    /// 1×2 與 2×1 的天數，以及放得下的時與分；天數很長時不寫分。
    fn slim_parts(target: &Target) -> (i64, Vec<(i64, &'static str)>) {
        let [(days, _), rest @ ..] = Self::precise_parts(target);
        let shown = if Self::is_long(target) { 1 } else { 2 };
        (days, rest.into_iter().take(shown).collect())
    }

    /// 天、時、分三欄的寬度，以及三欄共用、最長的一欄也放得下的字級。
    ///
    /// 天數較長時分得較寬；時與分固定以兩位數計，跨過 10 時欄位才不會移動。
    /// `width` 不含欄距，`unit` 為數字旁單位佔的寬度。
    fn part_columns(target: &Target, size: f32, width: f32, unit: f32) -> ([f32; 3], f32) {
        let days = (target.minutes_left / 1_440).to_string().len().max(2);
        let digits = [days, 2, 2];
        let units = |count: usize| f32::from(u8::try_from(count).unwrap_or(u8::MAX)) + 1.2;
        let total: f32 = digits.into_iter().map(units).sum();
        let widths = digits.map(|count| width * units(count) / total);
        let size = digits
            .into_iter()
            .zip(widths)
            .fold(size, |size, (count, width)| {
                fit_digits(size, count, width - unit)
            });
        (widths, size)
    }

    /// 數字與同一條基線上的小單位。
    fn number_with_unit(value: i64, unit: &str, size: f32) -> UiNode {
        const UNIT_DIP: f32 = 15.0;
        hstack(
            4.0,
            vec![
                text(value.to_string(), size, 500, SemanticColor::Primary),
                vstack(
                    0.0,
                    vec![
                        UiNode::caption("", baseline_pad(size, UNIT_DIP), false),
                        text(unit, UNIT_DIP, 500, SemanticColor::Secondary),
                    ],
                ),
                UiNode::Spacer,
            ],
        )
    }
}

/// `1×2` 與 `2×1` 的圓環直徑 (DIP)。
const SLIM_RING_DIP: f32 = 52.0;

/// `1×2` 與 `2×1` 的內容寬度 (DIP)。
const SLIM_WIDTH_DIP: f32 = 52.0;
const SHORT_WIDTH_DIP: f32 = 140.0;
/// 天數到幾位數時，窄卡要省略日期或分。
const LONG_DAYS_DIGITS: usize = 4;
/// [`Countdown::number_with_unit`] 的單位與間距佔的寬度 (DIP)。
const UNIT_SPACE_DIP: f32 = 20.0;

/// 焦點數字後單位的字級。
fn unit_size(number_size: f32) -> f32 {
    (number_size * 0.3).clamp(FONT_BODY_MIN_DIP, 24.0)
}

/// 讓 `count` 位數字放得進 `width` 的最大字級，不超過 `size`（等寬數字約 0.58 em）。
fn fit_digits(size: f32, count: usize, width: f32) -> f32 {
    let count = u16::try_from(count.max(1)).unwrap_or(u16::MAX);
    size.min(width / (0.58 * f32::from(count)))
}

/// `2027/1/1 週五`。
fn full_date(epoch_day: i64) -> String {
    format!("{} {}", short_date(epoch_day), weekday_text(epoch_day))
}

fn short_date(epoch_day: i64) -> String {
    let (year, month, day) = civil_from_days(epoch_day);
    format!("{year}/{month}/{day}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::visible_texts;

    /// 2026-12-10 19:56 台北時間（UTC 11:56）。
    const NOW_MS: u64 = (20_797 * 86_400 + 11 * 3_600 + 56 * 60) * 1_000;

    /// 測試用的宿主外殼：保存時區並以原本的生命週期呼叫倒數日模式。
    struct Host {
        inner: Countdown,
        now_ms: u64,
    }

    impl Host {
        fn new() -> Self {
            Self {
                inner: Countdown::default(),
                now_ms: 0,
            }
        }

        fn init(&mut self, config: &str, state: Option<&str>) {
            self.config(config);
            self.inner.restore_reminder_state(state);
        }

        fn config(&mut self, config: &str) {
            let offset = deskkit_sdk::time::parse_host_tz(config);
            self.inner
                .configure(config, offset.unwrap_or(self.inner.offset_minutes));
        }

        fn wake(&mut self, now_ms: u64) -> bool {
            self.now_ms = now_ms;
            let offset_minutes = self.inner.offset_minutes;
            self.inner.wakeup(Env {
                now_ms,
                offset_minutes,
            })
        }

        fn texts(&self, size: WidgetSize) -> Vec<String> {
            visible_texts(&self.inner.render(
                size,
                Env {
                    now_ms: self.now_ms,
                    offset_minutes: self.inner.offset_minutes,
                },
            ))
        }

        fn target(&self) -> Target {
            self.inner.target_at(&LocalDateTime::from_unix_ms(
                self.now_ms,
                self.inner.offset_minutes,
            ))
        }
    }

    fn widget(config: &str) -> Host {
        init_at(config, NOW_MS)
    }

    const ALL_SIZES: [WidgetSize; 7] = WidgetSize::ALL;

    #[test]
    fn defaults_to_next_new_year_without_any_configuration() {
        assert_eq!(
            widget("").texts(WidgetSize::Small2x2),
            ["新年", "2027/1/1 週五", "22", "天後", "已過 94%"]
        );
        for size in ALL_SIZES {
            let all = widget("").texts(size);
            assert!(all.contains(&"22".to_string()), "{size:?}: {all:?}");
        }
    }

    #[test]
    fn counts_down_today_and_past_dates() {
        let today = widget("title = 發表會\ntarget_date = 2026-12-10");
        let past = widget("title = 在一起\ntarget_date = 2026-08-04");
        for size in ALL_SIZES {
            assert!(today.texts(size).contains(&"今天".to_string()), "{size:?}");
            let all = past.texts(size);
            assert!(all.contains(&"128".to_string()), "{size:?}: {all:?}");
            assert!(all.contains(&"天前".to_string()), "{size:?}: {all:?}");
            assert!(!all.iter().any(|t| t.contains("已過")), "{size:?}: {all:?}");
        }
        // 無效日期：明說格式不對，不拿元旦的數字頂替
        assert_eq!(
            widget("title = 生日\ntarget_date = 2026-02-30").texts(WidgetSize::Small2x2),
            ["生日", "日期格式不正確", "請用 2027-03-15 格式"]
        );
        // 1970 年以前的生日照常運作
        let elder = widget("title = 生日\ntarget_date = 1958-03-15\nrepeat_yearly = true");
        assert!(
            elder
                .texts(WidgetSize::Small2x2)
                .contains(&"95".to_string())
        );
    }

    #[test]
    fn yearly_repeat_rolls_to_the_next_occurrence() {
        let birthday = widget("title = 生日\ntarget_date = 1990-03-15\nrepeat_yearly = true");
        assert_eq!(
            birthday.texts(WidgetSize::Medium4x2),
            [
                "生日",
                "2027/3/15 週一 · 每年",
                "95",
                "天後",
                "2026/3/15 起",
                "已過 74%"
            ]
        );
        // 2 月 29 日出生：平年落在 2 月 28 日
        assert_eq!(
            Countdown::next_yearly_occurrence(
                days_from_civil(2000, 2, 29),
                days_from_civil(2026, 12, 10)
            ),
            days_from_civil(2027, 2, 28)
        );
    }

    #[test]
    fn precise_style_shows_days_hours_minutes_and_redraws_per_minute() {
        let mut w = widget("countdown_display_style = precise");
        // 距離 2027/1/1 00:00：21 天 4 時 4 分，各尺寸說的是同一段時間
        assert_eq!(
            w.texts(WidgetSize::Small2x2),
            ["新年", "1/1", "21", "天", "4 時 4 分", "已過 94%"]
        );
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            assert_eq!(w.texts(size)[2..8], ["天", "21", "小時", "4", "分鐘", "4"]);
        }
        assert!(!w.wake(NOW_MS + 20_000));
        assert!(w.wake(NOW_MS + 60_000));

        let mut daily = widget("");
        assert!(!daily.wake(NOW_MS + 60_000));
        // 跨過當地午夜才重繪
        assert!(daily.wake(NOW_MS + 5 * 3_600_000));
    }

    /// 自己加的日子排在節日之前；過去的日期改算下一個週年。
    #[test]
    fn own_dates_come_before_holidays() {
        for style in ["days", "ring", "precise"] {
            let w = widget(&format!(
                "countdown_display_style = {style}\nmore_dates = 結婚紀念日 2020-06-01、媽媽生日 2027-03-15"
            ));
            for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
                let all = w.texts(size);
                let at = |name: &str| all.iter().position(|t| t == name);
                let (own, later, holiday) = (at("媽媽生日"), at("結婚紀念日"), at("行憲紀念日"));
                assert!(own.is_some() && own < later && later < holiday, "{all:?}");
                assert!(!all.iter().any(|t| t == "元旦"), "{all:?}");
            }
        }
    }

    #[test]
    fn ring_fills_as_the_day_approaches_over_one_year() {
        let ratio = |config: &str| Countdown::elapsed_ratio(&widget(config).target());
        // 剩 21 天 4 時，全程 365 天：已過約 94.2%
        let elapsed = ratio("");
        assert!(elapsed > 0.940 && elapsed < 0.945, "{elapsed}");
        // 越接近越滿；當天與過去是滿的，一年以上還是空的
        assert!(ratio("target_date = 2027-06-01") < elapsed);
        for (date, full) in [
            ("2026-12-10", 1.0),
            ("2026-08-04", 1.0),
            ("2060-10-01", 0.0),
        ] {
            let shown = ratio(&format!("target_date = {date}"));
            assert!((shown - full).abs() < f32::EPSILON, "{date}: {shown}");
        }
        let w = widget("countdown_display_style = ring");
        assert_eq!(
            w.texts(WidgetSize::Small2x2),
            ["新年", "已過 94%", "22 天後"]
        );
        // 圓環與旁邊的說明是同一個數字
        let medium = w.texts(WidgetSize::Medium4x2);
        assert!(medium.contains(&"已過 94%".to_string()), "{medium:?}");
    }

    fn rings(node: &UiNode) -> Vec<f32> {
        node.to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                deskkit_sdk::FlatNodeKind::RingGauge { ratio, .. } => Some(ratio),
                _ => None,
            })
            .collect()
    }

    /// 有進度的每個尺寸都寫出「已過」；沒有進度就不留空環，也不說「已過」。
    #[test]
    fn progress_is_always_named_and_never_empty() {
        let env = Env {
            now_ms: NOW_MS,
            offset_minutes: 480,
        };
        for style in ["days", "ring", "precise"] {
            let near = widget(&format!("countdown_display_style = {style}"));
            let far = widget(&format!(
                "target_date = 2060-10-01\nmore_dates = 十年之約 2036-01-01\ncountdown_display_style = {style}"
            ));
            for size in ALL_SIZES {
                let all = near.texts(size).join("|");
                // 窄卡只有圓環風格畫進度
                let drawn = style == "ring" || !size.is_slim();
                assert_eq!(all.contains("已過"), drawn, "{style} {size:?}: {all}");
                let node = far.inner.render(size, env);
                assert!(
                    rings(&node).iter().all(|ratio| *ratio > 0.0),
                    "{style} {size:?}"
                );
                let all = far.texts(size).join("|");
                assert!(!all.contains("已過"), "{style} {size:?}: {all}");
            }
        }
    }

    /// 橫列中 `needle` 所在的那一列需要的寬度：文字以保守的字寬估算，再加上間距。
    fn row_width(node: &UiNode, needle: &str) -> Option<f32> {
        fn natural(node: &UiNode) -> f32 {
            match node {
                UiNode::Text { content, size, .. } => {
                    #[allow(clippy::cast_precision_loss)]
                    let units = crate::events::text_units(content.trim_start_matches("[center]"))
                        as f32
                        / 100.0;
                    units * size
                }
                UiNode::HStack { gap, children, .. } => {
                    let gaps = u8::try_from(children.len().saturating_sub(1)).unwrap_or(0);
                    children.iter().map(natural).sum::<f32>() + gap * f32::from(gaps)
                }
                UiNode::VStack { children, .. } => children.iter().map(natural).fold(0.0, f32::max),
                _ => 0.0,
            }
        }
        match node {
            UiNode::HStack { .. } if visible_texts(node).iter().any(|t| t == needle) => {
                Some(natural(node))
            }
            UiNode::Text { content, .. } if content.trim_start_matches("[center]") == needle => {
                Some(natural(node))
            }
            UiNode::HStack { children, .. } | UiNode::VStack { children, .. } => {
                children.iter().find_map(|child| row_width(child, needle))
            }
            _ => None,
        }
    }

    /// 天數由一位到七位（西元 9999 年）：窄卡的數字、時間與單位都放得下，不靠省略號。
    #[test]
    fn slim_cards_keep_every_digit_and_unit_of_long_counts() {
        for (date, days) in [
            ("2026-12-15", 5),
            ("2027-11-01", 326),
            ("2029-12-31", 1_117),
            ("2060-10-01", 12_349),
            ("9999-12-31", 2_912_099),
        ] {
            for (style, shown, unit) in [("days", days, "天後"), ("precise", days - 1, "天")] {
                let w = widget(&format!(
                    "target_date = {date}\ncountdown_display_style = {style}"
                ));
                for (size, room) in [
                    (WidgetSize::Narrow1x2, SLIM_WIDTH_DIP),
                    (WidgetSize::Short2x1, SHORT_WIDTH_DIP),
                ] {
                    let env = Env {
                        now_ms: NOW_MS,
                        offset_minutes: 480,
                    };
                    let node = w.inner.render(size, env);
                    let all = visible_texts(&node);
                    assert!(all.iter().any(|t| t == unit), "{style} {size:?}: {all:?}");
                    let width = row_width(&node, &shown.to_string());
                    assert!(
                        width.is_some_and(|width| width <= room + 0.01),
                        "{date} {style} {size:?}: {width:?} > {room}, {all:?}"
                    );
                }
            }
        }
    }

    /// 天數再長，三欄的字級都一樣，而且加起來剛好是可用寬度。
    #[test]
    fn precise_columns_share_one_size() {
        for date in ["2027-01-01", "2027-11-01", "2060-10-01", "9999-12-31"] {
            let target = widget(&format!("target_date = {date}")).target();
            let (widths, size) = Countdown::part_columns(&target, 44.0, 288.0, UNIT_SPACE_DIP);
            assert!((widths.iter().sum::<f32>() - 288.0).abs() < 0.01);
            for ((value, _), width) in Countdown::precise_parts(&target).into_iter().zip(widths) {
                let digits = u8::try_from(value.to_string().len()).unwrap_or(u8::MAX);
                let need = 0.58 * f32::from(digits) * size + UNIT_SPACE_DIP;
                assert!(need <= width + 0.01, "{date}: {need} > {width}");
            }
        }
    }

    /// 紀念日的天數可達五位數：字級縮小，不擠出卡片。
    #[test]
    fn long_day_counts_shrink_to_fit() {
        assert!((fit_digits(44.0, 2, 96.0) - 44.0).abs() < f32::EPSILON);
        assert!(fit_digits(44.0, 5, 96.0) * 0.58 * 5.0 <= 96.01);
        let elder = widget("target_date = 1950-01-01");
        assert!(
            elder
                .texts(WidgetSize::Small2x2)
                .contains(&"28102".to_string())
        );
    }

    /// 新尺寸：三種風格都有名稱與天數；「精確到分」有天、時、分；無效日期說明原因。
    #[test]
    fn new_sizes_keep_the_name_and_the_number() {
        for size in [
            WidgetSize::Narrow1x2,
            WidgetSize::Short2x1,
            WidgetSize::Tall2x4,
        ] {
            for (style, expected) in [
                ("days", &["新年", "22", "天後"][..]),
                ("ring", &["新年", "22 天後"]),
                ("precise", &["新年", "21", "天", "4", "時", "分"]),
            ] {
                let all = widget(&format!("countdown_display_style = {style}")).texts(size);
                for text in expected {
                    assert!(
                        all.contains(&(*text).to_string()),
                        "{style} {size:?}: {all:?}"
                    );
                }
            }
            let invalid = widget("title = 生日\ntarget_date = 2026-02-30").texts(size);
            assert!(invalid.join("").contains("日期格式不正確"), "{invalid:?}");
        }
        // 一年以外只寫年份，窄卡才放得下
        let far = widget("title = 約定\ntarget_date = 2060-10-01").texts(WidgetSize::Narrow1x2);
        assert!(far.contains(&"2060 年".to_string()), "{far:?}");
    }

    #[test]
    fn follows_host_timezone() {
        let mut w = Host::new();
        w.init("host_tz_offset_min=840", None);
        assert!(w.wake(NOW_MS));
        assert!(w.texts(WidgetSize::Small2x2).contains(&"21".to_string()));
    }

    use deskkit_sdk::notify_stub::{NotifyCall, take_notify_calls};

    /// 2026-12-10 當地 (UTC+8) 某時刻的 UNIX ms。
    const fn local_ms(day: u64, hour: u64) -> u64 {
        ((20_797 + day) * 86_400 + hour * 3_600 - 8 * 3_600) * 1_000
    }

    /// 預約呼叫的 (id, 時間, 標題)。
    fn scheduled_ids(calls: &[NotifyCall]) -> Vec<(String, u64, String)> {
        calls
            .iter()
            .filter_map(|c| match c {
                NotifyCall::Schedule {
                    id,
                    at_ms,
                    notification,
                } => {
                    assert!(id.starts_with(TARGET_DAY_NOTIFICATION_ID));
                    assert_eq!(notification.body, "你倒數的日子到了。");
                    assert_eq!(notification.expires_after_secs, Some(86_400));
                    Some((id.clone(), *at_ms, notification.title.clone()))
                }
                _ => None,
            })
            .collect()
    }

    /// 預約呼叫的 (時間, 標題)。
    fn scheduled_at(calls: &[NotifyCall]) -> Vec<(u64, String)> {
        scheduled_ids(calls)
            .into_iter()
            .map(|(_, at, title)| (at, title))
            .collect()
    }

    fn init_at(config: &str, now_ms: u64) -> Host {
        reload_at(config, 480, None, now_ms)
    }

    #[test]
    fn reminds_at_nine_on_the_target_day_and_reschedules_on_change() {
        let _ = take_notify_calls();
        let mut w = widget("title = 發表會\ntarget_date = 2026-12-12");
        assert_eq!(
            scheduled_at(&take_notify_calls()),
            vec![(local_ms(2, 9), "發表會就是今天".to_string())]
        );
        // 每分鐘的喚醒不重複預約；跨日也不變
        assert!(!w.wake(NOW_MS + 60_000));
        let _ = w.wake(local_ms(1, 1));
        assert_eq!(take_notify_calls().len(), 0);
        // 改名稱：內容不同，重新預約
        w.config("title = 新品發表\ntarget_date = 2026-12-12\nhost_tz_offset_min=480");
        let _ = w.wake(local_ms(1, 2));
        assert_eq!(
            scheduled_at(&take_notify_calls()),
            vec![(local_ms(2, 9), "新品發表就是今天".to_string())]
        );
        // 清空日期：取消
        w.config("target_date = \nhost_tz_offset_min=480");
        let _ = w.wake(local_ms(1, 3));
        assert_eq!(take_notify_calls(), vec![NotifyCall::CancelAll]);
        // 只改外觀：不碰提醒
        w.config("target_date = \ncountdown_display_style = ring\nhost_tz_offset_min=480");
        let _ = w.wake(local_ms(1, 4));
        assert_eq!(take_notify_calls(), Vec::new());
    }

    #[test]
    fn restart_on_the_target_day_after_nine_leaves_the_overdue_reminder_to_the_host() {
        let _ = take_notify_calls();
        // 12/10 09:00 電腦關著，10:00 開機：宿主保存的提醒要補發一次，小工具不能取消或覆寫它
        let _today = init_at("title = 發表會\ntarget_date = 2026-12-10", local_ms(0, 10));
        assert_eq!(take_notify_calls(), Vec::new());
        // 每年重複：今年那一則照樣留給宿主，只另外預約明年（不同 id，不會覆寫今年的）
        let mut yearly = init_at(
            "title = 生日\ntarget_date = 1990-12-10\nrepeat_yearly = true",
            local_ms(0, 10),
        );
        assert_eq!(
            scheduled_ids(&take_notify_calls()),
            vec![(
                "target-day-2027".to_string(),
                local_ms(365, 9),
                "生日就是今天".to_string()
            )]
        );
        // 之後每分鐘的喚醒不再動它
        let _ = yearly.wake(local_ms(0, 11));
        assert_eq!(take_notify_calls(), Vec::new());
    }

    #[test]
    fn setting_today_after_nine_does_not_fire_but_yearly_repeat_moves_to_next_year() {
        let _ = take_notify_calls();
        // 使用者在今天 10:00 把日期改成今天：清掉舊的提醒，不補發今天的
        let mut w = init_at("title = 發表會\ntarget_date = 2026-12-20", local_ms(0, 8));
        let _ = take_notify_calls();
        w.config("title = 發表會\ntarget_date = 2026-12-10\nhost_tz_offset_min=480");
        let _ = w.wake(local_ms(0, 10));
        assert_eq!(take_notify_calls(), vec![NotifyCall::CancelAll]);
        let _yearly = widget("title = 生日\ntarget_date = 1990-12-10\nrepeat_yearly = true");
        assert_eq!(
            scheduled_at(&take_notify_calls()),
            vec![(local_ms(365, 9), "生日就是今天".to_string())]
        );
        // 今天 09:00 之前載入：今天提醒；09:00 到了之後跨過去，只預約明年，不取消今年那一則
        let mut early = init_at(
            "title = 生日\ntarget_date = 1990-12-10\nrepeat_yearly = true",
            local_ms(0, 8),
        );
        assert_eq!(
            scheduled_ids(&take_notify_calls()),
            vec![(
                "target-day-2026".to_string(),
                local_ms(0, 9),
                "生日就是今天".to_string()
            )]
        );
        let _ = early.wake(local_ms(0, 9) + 60_000);
        assert_eq!(
            scheduled_ids(&take_notify_calls()),
            vec![(
                "target-day-2027".to_string(),
                local_ms(365, 9),
                "生日就是今天".to_string()
            )]
        );
        // 未設定日期（倒數到元旦）與無效日期不提醒
        let _ = widget("");
        let _ = widget("target_date = 2026-02-30");
        assert_eq!(scheduled_at(&take_notify_calls()).len(), 0);
    }

    /// 模擬重新載入：以 `config` 初始化並還原上一個實例保存在 KV 的提醒狀態。
    fn reload_at(config: &str, tz: i32, state: Option<&str>, now_ms: u64) -> Host {
        let mut w = Host::new();
        w.init(&format!("{config}\nhost_tz_offset_min={tz}"), state);
        let _ = w.wake(now_ms);
        w
    }

    #[test]
    fn settings_changed_while_unloaded_clear_the_stale_reminder_on_reload() {
        let _ = take_notify_calls();
        let old = init_at("title = 發表會\ntarget_date = 2026-12-10", local_ms(0, 8));
        let _ = take_notify_calls();
        let state = old.inner.reminder_state();
        // 設定沒變：今天 09:00 已過，宿主保存的那一則照樣留給宿主補發
        let _same = reload_at(
            "title = 發表會\ntarget_date = 2026-12-10",
            480,
            Some(&state),
            local_ms(0, 10),
        );
        assert_eq!(take_notify_calls(), Vec::new());
        // 未載入時改了名稱（或改完立刻被強制結束）：宿主保存的是舊提醒，清掉且今天不補發
        let renamed = reload_at(
            "title = 新品發表\ntarget_date = 2026-12-10",
            480,
            Some(&state),
            local_ms(0, 10),
        );
        assert_eq!(take_notify_calls(), vec![NotifyCall::CancelAll]);
        // 對齊之後保存新的簽章，再重新載入就不再當作設定改變
        let _again = reload_at(
            "title = 新品發表\ntarget_date = 2026-12-10",
            480,
            Some(&renamed.inner.reminder_state()),
            local_ms(0, 11),
        );
        assert_eq!(take_notify_calls(), Vec::new());
        // 認不得的格式當作沒有保存
        let _unknown = reload_at(
            "title = 新品發表\ntarget_date = 2026-12-10",
            480,
            Some("9\nwhatever"),
            local_ms(0, 11),
        );
        assert_eq!(take_notify_calls(), Vec::new());
    }

    #[test]
    fn travelling_west_after_the_reminder_fired_does_not_fire_it_again() {
        let _ = take_notify_calls();
        let mut w = init_at("title = 發表會\ntarget_date = 2026-12-10", local_ms(0, 8));
        assert_eq!(scheduled_at(&take_notify_calls()).len(), 1);
        // 09:00 提醒送出後飛往 UTC-8：當地又回到 12/9 傍晚，12/10 09:00 變成未來，但不再預約
        let _ = w.wake(local_ms(0, 9) + 60_000);
        w.config("title = 發表會\ntarget_date = 2026-12-10\nhost_tz_offset_min=-480");
        let _ = w.wake(local_ms(0, 9) + 120_000);
        assert_eq!(take_notify_calls(), vec![NotifyCall::CancelAll]);
        // 重新開機後在 UTC-8 載入也一樣
        let _ = reload_at(
            "title = 發表會\ntarget_date = 2026-12-10",
            -480,
            Some(&w.inner.reminder_state()),
            local_ms(0, 10),
        );
        assert_eq!(take_notify_calls(), vec![NotifyCall::CancelAll]);
        // 每年重複：跳過已提醒過的今年，改為明年
        let mut yearly = init_at(
            "title = 生日\ntarget_date = 1990-12-10\nrepeat_yearly = true",
            local_ms(0, 8),
        );
        let _ = yearly.wake(local_ms(0, 9) + 60_000);
        let _ = take_notify_calls();
        yearly.config(
            "title = 生日\ntarget_date = 1990-12-10\nrepeat_yearly = true\nhost_tz_offset_min=-480",
        );
        let _ = yearly.wake(local_ms(0, 9) + 120_000);
        let calls = take_notify_calls();
        assert_eq!(calls.first(), Some(&NotifyCall::CancelAll));
        assert_eq!(
            scheduled_ids(&calls),
            vec![(
                "target-day-2027".to_string(),
                local_ms(365, 9) + 16 * 3_600_000,
                "生日就是今天".to_string()
            )]
        );
    }
}
