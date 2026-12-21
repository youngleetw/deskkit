//! 官方內建小工具：倒數日（距離重要日子還有幾天；日子過了則改為正數的紀念日）。
//!
//! 未設定日期時自動倒數到下一個元旦，放上桌面即可使用，不需要任何設定。
//! 預設每天只重繪一次；只有「天時分」風格才每分鐘更新。
//!
//! 使用者設定了日期時，請宿主在那天當地 09:00 提醒（`FP-34`，排程 id [`TARGET_DAY_NOTIFICATION_ID`]，
//! 每年重複的日子加上年份，例如 `target-day-2027`）。設定當下已過了當天 09:00 就不提醒；
//! 未設定日期（倒數到元旦）不提醒。
//!
//! 重新載入（開機、程式重新啟動）時若今天就是目標日且已過 09:00，宿主保存的提醒留給宿主補發，
//! 小工具不取消也不覆寫它；每年重複的只另外預約明年那一則（不同 id）。
//!
//! 提醒的設定簽章與「已提醒過的目標日」存在宿主的隔離 KV（[`REMINDER_STATE_KV_KEY`]）：
//! 小工具未載入時設定被改過（或改完立刻被強制結束），重新載入時視同設定改變，清掉過時的提醒；
//! 已提醒過的那一天不再預約，時區往西移（同一天的 09:00 又變成未來）也不會再提醒一次。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::time::{
    LocalDateTime, civil_from_days, config_pairs, days_from_civil, days_in_month, parse_date,
    parse_host_tz, weekday_from_days,
};
use deskkit_sdk::{
    ClickAction, FrameContext, Notification, SemanticColor, UiNode, Urgency, Widget, WidgetSize,
    host_cancel_all_notifications, host_kv_get, host_kv_set, host_schedule_notification,
};

/// 目標日提醒的排程 id。
pub const TARGET_DAY_NOTIFICATION_ID: &str = "target-day";
/// 提醒狀態（格式版本、已提醒過的目標日、設定簽章）在宿主 KV 的鍵。
pub const REMINDER_STATE_KV_KEY: &str = "reminder_state";
/// 提醒狀態的格式版本。
const REMINDER_STATE_VERSION: &str = "1";
/// 目標日當地幾點提醒。
const REMIND_HOUR: i64 = 9;
/// 目標日提醒逾時多久後不再補發（秒）：當天之內開機都還會提醒。
const TARGET_DAY_EXPIRES_SECS: u32 = 86_400;

const WEEKDAYS: [&str; 7] = ["週一", "週二", "週三", "週四", "週五", "週六", "週日"];

/// 倒數日小工具的呈現風格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CountdownStyle {
    /// 大字天數
    Days,
    /// 圓環進度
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

/// 倒數日小工具實例狀態。
#[derive(Debug)]
pub struct CountdownWidget {
    title: String,
    target_day: Option<i64>,
    repeat_yearly: bool,
    /// 使用者填了日期但無法解析
    date_invalid: bool,
    style: CountdownStyle,
    local_offset_minutes: i32,
    last_timestamp_ms: u64,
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

impl Default for CountdownWidget {
    fn default() -> Self {
        Self {
            title: String::new(),
            target_day: None,
            repeat_yearly: false,
            date_invalid: false,
            style: CountdownStyle::Days,
            local_offset_minutes: 8 * 60,
            last_timestamp_ms: 0,
            last_signature: None,
            scheduled: None,
            reminder_sync: ReminderSync::Reloaded,
            last_passed_day: None,
            persisted_state: None,
        }
    }
}

impl CountdownWidget {
    fn apply_config(&mut self, config: &str) {
        if let Some(offset) = parse_host_tz(config) {
            self.local_offset_minutes = offset;
        }
        for (key, value) in config_pairs(config) {
            match key {
                "title" => self.title = value.trim().to_string(),
                "target_date" => {
                    // 留空是「未設定」（倒數到元旦）；填了卻解析不出來才是錯誤
                    self.target_day = parse_date(value);
                    self.date_invalid = self.target_day.is_none() && !value.trim().is_empty();
                }
                "repeat_yearly" => self.repeat_yearly = value == "true",
                "display_style" => {
                    self.style = match value {
                        "ring" => CountdownStyle::Ring,
                        "precise" => CountdownStyle::Precise,
                        _ => CountdownStyle::Days,
                    };
                }
                _ => {}
            }
        }
        // 設定改變後下一次喚醒必定重繪
        self.last_signature = None;
    }

    /// 與提醒有關的設定；改變時提醒才需要重新對齊。
    fn reminder_settings(&self) -> (Option<i64>, bool, bool, String, i32) {
        (
            self.target_day,
            self.date_invalid,
            self.repeat_yearly,
            self.title.clone(),
            self.local_offset_minutes,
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
    fn restore_reminder_state(&mut self, raw: Option<&str>) {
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
        let secs =
            epoch_day * 86_400 + REMIND_HOUR * 3_600 - i64::from(self.local_offset_minutes) * 60;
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
        let today = LocalDateTime::from_unix_ms(now_ms, self.local_offset_minutes).epoch_day;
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
        let today = LocalDateTime::from_unix_ms(now_ms, self.local_offset_minutes).epoch_day;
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
                    Some(LocalDateTime::from_unix_ms(now_ms, self.local_offset_minutes).epoch_day);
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
        let minutes_left = (days_left * 1_440 - i64::from(now.hour * 60 + now.minute)).max(0);
        Target {
            epoch_day,
            days_left,
            minutes_left,
        }
    }

    fn now(&self, ctx_timestamp_ms: u64) -> LocalDateTime {
        let ts = if self.last_timestamp_ms == 0 {
            ctx_timestamp_ms
        } else {
            self.last_timestamp_ms
        };
        LocalDateTime::from_unix_ms(ts, self.local_offset_minutes)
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

    fn date_text(target: &Target) -> String {
        let (year, month, day) = civil_from_days(target.epoch_day);
        let weekday = WEEKDAYS[weekday_from_days(target.epoch_day) as usize % 7];
        format!("{year}/{month}/{day} {weekday}")
    }

    /// 焦點數字與其單位說明（例如 `("22", "天後")`、`("今天", "")`、`("128", "天前")`）。
    ///
    /// 「天時分」風格的焦點是完整天數（`21 天`），其餘時分寫在下一行，
    /// 兩個數字相加才是剩餘時間，不會出現「22 天後」與「21 天 4 時」並列的矛盾。
    fn headline(&self, target: &Target) -> (String, &'static str) {
        match target.days_left {
            0 => ("今天".to_string(), ""),
            d if d > 0 && self.style == CountdownStyle::Precise => {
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

    /// 進度條的說明（例如 `2026/1/1 起 · 已過 96%`）：先寫基準日，百分比才有意義。
    fn elapsed_text(target: &Target) -> String {
        let (year, month, day) = civil_from_days(Self::span_start(target));
        let elapsed = (1.0 - Self::remaining_ratio(target)) * 100.0;
        format!("{year}/{month}/{day} 起 · 已過 {elapsed:.0}%")
    }

    /// 焦點數字之外的一行補充：「天時分」風格是餘下的時分；每年重複的日子另註「每年」。
    ///
    /// 其餘風格不再換算週數：「14 天後」與「還有 2 週」說的是同一件事，不重複寫兩次。
    fn secondary_text(&self, target: &Target) -> Option<String> {
        let base = if self.style == CountdownStyle::Precise {
            Self::precise_remainder(target)
        } else {
            None
        };
        if self.repeat_yearly && self.target_day.is_some() {
            Some(base.map_or_else(|| "每年".to_string(), |text| format!("{text} · 每年")))
        } else {
            base
        }
    }

    /// 剩餘比例（`1.0` 為整整一年前，`0.0` 為目標日 00:00）。
    ///
    /// 全程固定為「上一個同月同日到目標日」的一年，使用者不需要設定任何東西；
    /// 目標日當天與已過去的日子視為圓滿（`1.0`）。
    fn remaining_ratio(target: &Target) -> f32 {
        if target.days_left <= 0 {
            return 1.0;
        }
        let span_minutes = (target.epoch_day - Self::span_start(target)).max(1) * 1_440;
        #[allow(clippy::cast_precision_loss)]
        let ratio = target.minutes_left as f32 / span_minutes as f32;
        ratio.clamp(0.0, 1.0)
    }

    fn accent(target: &Target) -> SemanticColor {
        if target.days_left == 0 {
            SemanticColor::Accent
        } else {
            SemanticColor::Primary
        }
    }

    fn title_node(&self) -> UiNode {
        UiNode::Text {
            content: self.display_title().to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    fn headline_node(&self, target: &Target, size: f32) -> UiNode {
        let (number, unit) = self.headline(target);
        let number_node = UiNode::Text {
            content: number,
            // 「今天」是文字而非數字，略小一級才不會壓過標題
            size: if target.days_left == 0 {
                size * 0.8
            } else {
                size
            },
            weight: 500,
            color: Self::accent(target),
            tabular_nums: true,
            ellipsis: false,
        };
        if unit.is_empty() {
            return number_node;
        }
        // 單位是數字旁的 Tertiary 計量文字：橫列垂直置中即可，不再墊空白文字對基線
        UiNode::HStack {
            gap: 4.0,
            padding: 0.0,
            children: vec![
                number_node,
                UiNode::metric_unit(unit, UNIT_SIZE),
                UiNode::Spacer,
            ],
        }
    }

    /// 圓環顯示剩餘比例：中央是剩餘天數，圓弧隨日子接近而耗盡，兩者說的是同一件事。
    fn ring_node(&self, target: &Target) -> UiNode {
        let (number, unit) = self.headline(target);
        UiNode::RingGauge {
            // 單位緊貼在圓環下方，數字與單位讀起來是一組
            label: unit.to_string(),
            ratio: Self::remaining_ratio(target),
            value_text: number,
            color: SemanticColor::Accent,
        }
    }

    /// 已過比例進度條（起算日到目標日，2×2 與 4×2 共用同一比例與樣式）；
    /// 目標日當天或已過去時為 `None`（不畫已滿的空條）。
    fn elapsed_bar(target: &Target) -> Option<UiNode> {
        (target.days_left > 0).then(|| UiNode::ProgressBar {
            label: String::new(),
            ratio: 1.0 - Self::remaining_ratio(target),
            value_text: String::new(),
            color: SemanticColor::Accent,
        })
    }

    /// 日期填了卻無法解析：明說哪裡不對，不拿別的日子的數字頂替。
    fn render_invalid(&self) -> UiNode {
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children: vec![
                self.title_node(),
                UiNode::Spacer,
                UiNode::Text {
                    content: "日期格式不正確".to_string(),
                    size: 15.0,
                    weight: 600,
                    color: SemanticColor::Primary,
                    tabular_nums: false,
                    ellipsis: true,
                },
                UiNode::caption("請用 2027-03-15 格式", 11.0, true),
            ],
        }
    }

    fn render_small(&self, target: &Target) -> UiNode {
        let children = match self.style {
            // 小尺寸只留名稱與圓環：數字、單位（圓環下方）一組讀完，不再堆第二行說明
            CountdownStyle::Ring => vec![self.title_node(), self.ring_node(target)],
            CountdownStyle::Days | CountdownStyle::Precise => {
                // 焦點數字緊接標題；「天時分」的餘數貼在數字下方；
                // 底部為已過比例進度條（與 4×2 相同）緊貼目標日期，數字與日期之間不留空帶
                let remainder = if self.style == CountdownStyle::Precise {
                    Self::precise_remainder(target)
                } else {
                    None
                };
                // 多一行餘數時焦點數字縮一級，整組（含進度條）才放得進 2×2 的高度
                let size = if remainder.is_some() { 36.0 } else { 44.0 };
                let mut children = vec![self.title_node(), self.headline_node(target, size)];
                children.extend(remainder.map(|text| UiNode::caption(text, 11.0, true)));
                children.push(UiNode::Spacer);
                children.extend(Self::elapsed_bar(target));
                children.push(UiNode::Text {
                    content: Self::date_text(target),
                    size: 11.0,
                    weight: 500,
                    color: SemanticColor::Tertiary,
                    tabular_nums: true,
                    ellipsis: true,
                });
                children
            }
        };
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children,
        }
    }

    fn render_medium(&self, target: &Target) -> UiNode {
        if self.style == CountdownStyle::Ring {
            let mut right = vec![
                self.title_node(),
                UiNode::Text {
                    content: Self::date_text(target),
                    size: 11.0,
                    weight: 500,
                    color: SemanticColor::Tertiary,
                    tabular_nums: true,
                    ellipsis: true,
                },
                UiNode::Spacer,
            ];
            if let Some(secondary) = self.secondary_text(target) {
                right.push(UiNode::caption(secondary, 11.0, true));
            }
            // 圓環畫的是剩餘比例：貼底註明它的基準日與已過比例
            if target.days_left > 0 {
                right.push(UiNode::caption(Self::elapsed_text(target), 11.0, true));
            }
            return UiNode::HStack {
                gap: 16.0,
                padding: 16.0,
                children: vec![
                    self.ring_node(target),
                    UiNode::VStack {
                        gap: 4.0,
                        padding: 0.0,
                        children: right,
                    },
                ],
            };
        }
        // 名稱與日期一列在上；焦點數字與橫跨全寬的進度條由上而下屬於同一組，
        // 進度條下方單行說明它的基準：「2026/1/1 起 · 已過 96%」（每年重複的日子右端註「每年」）
        let mut children = vec![
            UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: vec![
                    self.title_node(),
                    UiNode::Text {
                        content: Self::date_text(target),
                        size: 11.0,
                        weight: 500,
                        color: SemanticColor::Tertiary,
                        tabular_nums: true,
                        ellipsis: true,
                    },
                ],
            },
            UiNode::Spacer,
            // 「精確」樣式在數字下方多一行「時分」：焦點數字縮一級，整組才放得進 4×2 的高度
            self.headline_node(
                target,
                if self.style == CountdownStyle::Precise {
                    28.0
                } else {
                    44.0
                },
            ),
        ];
        let secondary = self.secondary_text(target);
        // 「天時分」的餘數與焦點數字相加才是剩餘時間，必須緊貼在數字下方
        let remainder_first = self.style == CountdownStyle::Precise || target.days_left <= 0;
        let mut below_bar = Vec::with_capacity(2);
        if remainder_first {
            children.extend(
                secondary
                    .clone()
                    .map(|text| UiNode::caption(text, 12.0, true)),
            );
        }
        if let Some(bar) = Self::elapsed_bar(target) {
            children.push(bar);
            below_bar.push(UiNode::caption(Self::elapsed_text(target), 12.0, true));
            if !remainder_first {
                below_bar.extend(secondary.map(|text| UiNode::caption(text, 12.0, true)));
            }
            children.push(UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: below_bar,
            });
        }
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children,
        }
    }
}

/// 焦點數字後單位（「天後」「天前」「小時」）的字級 (DIP)。
const UNIT_SIZE: f32 = 13.0;

impl Widget for CountdownWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.countdown"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        self.restore_reminder_state(host_kv_get(REMINDER_STATE_KV_KEY).as_deref());
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        let before = self.reminder_settings();
        self.apply_config(config);
        if self.reminder_settings() != before {
            self.reminder_sync = ReminderSync::Changed;
        }
        Ok(())
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        // 畫面最快每分鐘才變一次：預約下一個整分，在那之前宿主不必再喚醒
        let _ = deskkit_sdk::host_request_wakeup((timestamp_ms / 60_000 + 1) * 60_000);
        self.last_timestamp_ms = timestamp_ms;
        self.sync_reminder(timestamp_ms);
        let now = LocalDateTime::from_unix_ms(timestamp_ms, self.local_offset_minutes);
        let target = self.target_at(&now);
        // 只有畫面上看得見的數字改變才重繪：一般風格每天一次，「天時分」風格每分鐘一次
        let signature = (
            now.epoch_day,
            if self.style == CountdownStyle::Precise {
                target.minutes_left
            } else {
                target.days_left
            },
        );
        if self.last_signature == Some(signature) {
            return false;
        }
        self.last_signature = Some(signature);
        true
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let now = self.now(ctx.timestamp_ms);
        let target = self.target_at(&now);
        if self.date_invalid {
            return self.render_invalid();
        }
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(&target),
            _ => self.render_medium(&target),
        }
    }
}

deskkit_sdk::export_widget!(CountdownWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{FlatNodeKind, ThemeMode};

    use super::*;

    /// 2026-12-10 19:56 台北時間（UTC 11:56）。
    const NOW_MS: u64 = (20_797 * 86_400 + 11 * 3_600 + 56 * 60) * 1_000;

    fn widget(config: &str) -> CountdownWidget {
        let mut w = CountdownWidget::default();
        assert!(
            w.on_init(&format!("{config}\nhost_tz_offset_min=480"))
                .is_ok()
        );
        assert!(w.on_wakeup(NOW_MS));
        w
    }

    fn texts(w: &CountdownWidget, size: WidgetSize) -> Vec<String> {
        w.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                // 空白文字不算畫面上的文字
                FlatNodeKind::Text { content, .. } if content.is_empty() => None,
                FlatNodeKind::Text { content, .. } => Some(content),
                FlatNodeKind::RingGauge { value_text, .. } => Some(value_text),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn defaults_to_next_new_year_without_any_configuration() {
        let w = widget("");
        let all = texts(&w, WidgetSize::Small2x2);
        assert_eq!(all, vec!["新年", "22", "天後", "2027/1/1 週五"]);
    }

    /// 依版面順序取出卡面上的進度條比例。
    fn bar_ratios(w: &CountdownWidget, size: WidgetSize) -> Vec<f32> {
        w.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::ProgressBar { ratio, .. } => Some(ratio),
                _ => None,
            })
            .collect()
    }

    /// 2×2：焦點數字與底部日期之間是一條與 4×2 同比例、同樣式的已過比例進度條，
    /// 緊貼在日期上方；目標日當天或已過去時不畫。
    #[test]
    fn small_card_shows_the_same_elapsed_bar_as_medium() {
        for config in ["", "display_style = precise"] {
            let w = widget(config);
            let small = bar_ratios(&w, WidgetSize::Small2x2);
            assert_eq!(small.len(), 1, "{config}");
            assert_eq!(small, bar_ratios(&w, WidgetSize::Medium4x2), "{config}");
            assert!((small[0] - 0.94).abs() < 0.01, "{small:?}");
            let flat = w
                .on_render(&FrameContext::for_size(
                    WidgetSize::Small2x2,
                    ThemeMode::Dark,
                    1.0,
                ))
                .to_flat_nodes();
            let bar = flat
                .iter()
                .position(|n| matches!(n.kind, FlatNodeKind::ProgressBar { .. }));
            assert!(bar.is_some_and(|i| matches!(
                &flat[i + 1].kind,
                FlatNodeKind::Text { content, .. } if content == "2027/1/1 週五"
            )));
            assert!(bar.is_some_and(|i| matches!(flat[i - 1].kind, FlatNodeKind::Spacer)));
        }
        for config in [
            "target_date = 2026-12-10",
            "target_date = 2026-08-04",
            "display_style = ring",
        ] {
            assert!(
                bar_ratios(&widget(config), WidgetSize::Small2x2).is_empty(),
                "{config}"
            );
        }
    }

    #[test]
    fn counts_down_today_and_past_dates() {
        let today = widget("title = 發表會\ntarget_date = 2026-12-10");
        assert_eq!(
            texts(&today, WidgetSize::Small2x2),
            vec!["發表會", "今天", "2026/12/10 週四"]
        );
        let past = widget("title = 在一起\ntarget_date = 2026-08-04");
        let all = texts(&past, WidgetSize::Small2x2);
        assert!(all.contains(&"128".to_string()) && all.contains(&"天前".to_string()));
        // 無效日期：明說格式不對，保留使用者的名稱，不拿元旦的數字頂替
        let invalid = widget("title = 生日\ntarget_date = 2026-02-30");
        assert_eq!(
            texts(&invalid, WidgetSize::Small2x2),
            vec!["生日", "日期格式不正確", "請用 2027-03-15 格式"]
        );
        // 留空不是錯誤：倒數到元旦
        let blank = widget("target_date = ");
        assert!(texts(&blank, WidgetSize::Small2x2).contains(&"22".to_string()));
        // 1970 年以前的生日照常運作
        let elder = widget("title = 生日\ntarget_date = 1958-03-15\nrepeat_yearly = true");
        let all = texts(&elder, WidgetSize::Small2x2);
        assert!(all.contains(&"95".to_string()), "{all:?}");
    }

    #[test]
    fn yearly_repeat_rolls_to_the_next_occurrence() {
        let birthday = widget("title = 生日\ntarget_date = 1990-03-15\nrepeat_yearly = true");
        let all = texts(&birthday, WidgetSize::Medium4x2);
        assert!(all.contains(&"95".to_string()), "{all:?}");
        assert!(all.contains(&"2027/3/15 週一".to_string()), "{all:?}");
        // 不再換算週數（與「95 天後」重複）；每年重複只註一次「每年」
        assert!(all.contains(&"每年".to_string()), "{all:?}");
        assert!(
            !all.iter().any(|t| t.contains('週') && t.contains("還有")),
            "{all:?}"
        );
        // 進度條下方單行說明基準與已過比例：2026/3/15 起算，距 3/15 還有 95 天，全程 365 天
        assert!(
            all.contains(&"2026/3/15 起 · 已過 74%".to_string()),
            "{all:?}"
        );
        // 新年（預設）：起算日為今年元旦；同一資訊不出現兩次
        let new_year = texts(&widget(""), WidgetSize::Medium4x2);
        assert_eq!(
            new_year,
            vec![
                "新年",
                "2027/1/1 週五",
                "22",
                "天後",
                "2026/1/1 起 · 已過 94%"
            ]
        );
        let ring = texts(&widget("display_style = ring"), WidgetSize::Medium4x2);
        assert!(
            ring.contains(&"2026/1/1 起 · 已過 94%".to_string()),
            "{ring:?}"
        );
        // 2 月 29 日出生：平年落在 2 月 28 日
        assert_eq!(
            CountdownWidget::next_yearly_occurrence(
                days_from_civil(2000, 2, 29),
                days_from_civil(2026, 12, 10)
            ),
            days_from_civil(2027, 2, 28)
        );
    }

    #[test]
    fn precise_style_shows_days_hours_minutes_and_redraws_per_minute() {
        let mut w = widget("display_style = precise");
        // 距離 2027/1/1 00:00：21 天 4 時 4 分；焦點數字與餘數相加才是剩餘時間，不互相矛盾
        assert_eq!(
            texts(&w, WidgetSize::Small2x2),
            vec!["新年", "21", "天", "4 時 4 分", "2027/1/1 週五"]
        );
        let medium = texts(&w, WidgetSize::Medium4x2);
        assert!(medium.contains(&"21".to_string()) && !medium.contains(&"22".to_string()));
        assert!(!w.on_wakeup(NOW_MS + 20_000));
        assert!(w.on_wakeup(NOW_MS + 60_000));

        let mut daily = widget("");
        assert!(!daily.on_wakeup(NOW_MS + 60_000));
        // 跨過當地午夜才重繪
        assert!(daily.on_wakeup(NOW_MS + 5 * 3_600_000));
    }

    #[test]
    fn ring_drains_as_the_day_approaches_over_one_year() {
        let w = widget("display_style = ring");
        let now = LocalDateTime::from_unix_ms(NOW_MS, 480);
        let target = w.target_at(&now);
        // 剩 21 天 4 時，全程 365 天：約 5.8%
        let remaining = CountdownWidget::remaining_ratio(&target);
        assert!(remaining > 0.055 && remaining < 0.060, "{remaining}");
        assert_eq!(texts(&w, WidgetSize::Small2x2), vec!["新年", "22"]);
        // 目標日當天圓滿
        let today = widget("display_style = ring\ntarget_date = 2026-12-10");
        let target = today.target_at(&now);
        assert!((CountdownWidget::remaining_ratio(&target) - 1.0).abs() < f32::EPSILON);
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

    fn init_at(config: &str, now_ms: u64) -> CountdownWidget {
        let mut w = CountdownWidget::default();
        assert!(
            w.on_init(&format!("{config}\nhost_tz_offset_min=480"))
                .is_ok()
        );
        let _ = w.on_wakeup(now_ms);
        w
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
        assert!(!w.on_wakeup(NOW_MS + 60_000));
        let _ = w.on_wakeup(local_ms(1, 1));
        assert_eq!(take_notify_calls().len(), 0);
        // 改名稱：內容不同，重新預約
        assert!(
            w.on_config_changed(
                "title = 新品發表\ntarget_date = 2026-12-12\nhost_tz_offset_min=480"
            )
            .is_ok()
        );
        let _ = w.on_wakeup(local_ms(1, 2));
        assert_eq!(
            scheduled_at(&take_notify_calls()),
            vec![(local_ms(2, 9), "新品發表就是今天".to_string())]
        );
        // 清空日期：取消
        assert!(
            w.on_config_changed("target_date = \nhost_tz_offset_min=480")
                .is_ok()
        );
        let _ = w.on_wakeup(local_ms(1, 3));
        assert_eq!(take_notify_calls(), vec![NotifyCall::CancelAll]);
        // 只改外觀：不碰提醒
        assert!(
            w.on_config_changed("target_date = \ndisplay_style = ring\nhost_tz_offset_min=480")
                .is_ok()
        );
        let _ = w.on_wakeup(local_ms(1, 4));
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
        let _ = yearly.on_wakeup(local_ms(0, 11));
        assert_eq!(take_notify_calls(), Vec::new());
    }

    #[test]
    fn setting_today_after_nine_does_not_fire_but_yearly_repeat_moves_to_next_year() {
        let _ = take_notify_calls();
        // 使用者在今天 10:00 把日期改成今天：清掉舊的提醒，不補發今天的
        let mut w = init_at("title = 發表會\ntarget_date = 2026-12-20", local_ms(0, 8));
        let _ = take_notify_calls();
        assert!(
            w.on_config_changed("title = 發表會\ntarget_date = 2026-12-10\nhost_tz_offset_min=480")
                .is_ok()
        );
        let _ = w.on_wakeup(local_ms(0, 10));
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
        let _ = early.on_wakeup(local_ms(0, 9) + 60_000);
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
    fn reload_at(config: &str, tz: i32, state: Option<&str>, now_ms: u64) -> CountdownWidget {
        let mut w = CountdownWidget::default();
        assert!(
            w.on_init(&format!("{config}\nhost_tz_offset_min={tz}"))
                .is_ok()
        );
        w.restore_reminder_state(state);
        let _ = w.on_wakeup(now_ms);
        w
    }

    #[test]
    fn settings_changed_while_unloaded_clear_the_stale_reminder_on_reload() {
        let _ = take_notify_calls();
        let old = init_at("title = 發表會\ntarget_date = 2026-12-10", local_ms(0, 8));
        let _ = take_notify_calls();
        let state = old.reminder_state();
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
            Some(&renamed.reminder_state()),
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
        let _ = w.on_wakeup(local_ms(0, 9) + 60_000);
        assert!(
            w.on_config_changed(
                "title = 發表會\ntarget_date = 2026-12-10\nhost_tz_offset_min=-480"
            )
            .is_ok()
        );
        let _ = w.on_wakeup(local_ms(0, 9) + 120_000);
        assert_eq!(take_notify_calls(), vec![NotifyCall::CancelAll]);
        // 重新開機後在 UTC-8 載入也一樣
        let _ = reload_at(
            "title = 發表會\ntarget_date = 2026-12-10",
            -480,
            Some(&w.reminder_state()),
            local_ms(0, 10),
        );
        assert_eq!(take_notify_calls(), vec![NotifyCall::CancelAll]);
        // 每年重複：跳過已提醒過的今年，改為明年
        let mut yearly = init_at(
            "title = 生日\ntarget_date = 1990-12-10\nrepeat_yearly = true",
            local_ms(0, 8),
        );
        let _ = yearly.on_wakeup(local_ms(0, 9) + 60_000);
        let _ = take_notify_calls();
        assert!(
            yearly
                .on_config_changed(
                    "title = 生日\ntarget_date = 1990-12-10\nrepeat_yearly = true\nhost_tz_offset_min=-480"
                )
                .is_ok()
        );
        let _ = yearly.on_wakeup(local_ms(0, 9) + 120_000);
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

    #[test]
    fn unit_is_tertiary_text_beside_the_number() {
        let w = widget("");
        for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
            let flat = w
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            // 「天後」直接緊接在數字後：Tertiary 計量文字，不再包直欄墊空白對基線
            let unit = flat
                .iter()
                .find(|n| {
                    matches!(
                        &n.kind,
                        FlatNodeKind::Text { content, .. } if content == "天後"
                    )
                })
                .expect("天後");
            assert!(
                matches!(
                    &unit.kind,
                    FlatNodeKind::Text {
                        size: unit_size,
                        weight: 400,
                        color,
                        ..
                    } if (*unit_size - UNIT_SIZE).abs() < 0.01 && *color == SemanticColor::Tertiary
                ),
                "{size:?}"
            );
            // 單位的父節點是與數字同列的橫列，間距 4 DIP
            let parent = flat
                .iter()
                .find(|n| n.id == unit.parent.unwrap_or(u32::MAX))
                .expect("unit parent");
            assert!(
                matches!(parent.kind, FlatNodeKind::HStack)
                    && (parent.style.gap - 4.0).abs() < 0.01,
                "{size:?}"
            );
            // 基線光學補償已移除：畫面上不再有空白文字
            assert!(
                !flat.iter().any(|n| matches!(
                    &n.kind,
                    FlatNodeKind::Text { content, .. } if content.is_empty()
                )),
                "{size:?}"
            );
        }
    }

    #[test]
    fn follows_host_timezone() {
        // 同一瞬間在 UTC-8 仍是 12/10 清晨，距元旦仍是 22 天；在 UTC+14 已是 12/11
        let mut w = CountdownWidget::default();
        assert!(w.on_init("host_tz_offset_min=840").is_ok());
        assert!(w.on_wakeup(NOW_MS));
        assert!(texts(&w, WidgetSize::Small2x2).contains(&"21".to_string()));
    }
}
