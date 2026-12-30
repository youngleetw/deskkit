//! 番茄鐘：專注與休息輪流倒數，每四輪一次長休息，一個階段結束後停在下一個階段等使用者開始。
//!
//! 計時以「結束時間點」為準，連同階段與完成數存在隔離 KV（[`STATE_KV_KEY`]）：重新啟動後接著倒數，
//! 期間已過了結束時間點就照常進入下一階段。鍵名與格式沿用搬家前的番茄鐘，舊卡片的倒數不會中斷。
//!
//! 階段結束的提醒只由宿主排程送出；小工具在階段結束時不另外通知，不會重複。

#![forbid(unsafe_code)]

mod plan;

use deskkit_sdk::{ConfigMemory, SemanticColor, UiNode, WidgetSize, host_kv_get, host_kv_set};

use crate::frame::{Face, Key};
use crate::history::{Clock, DayLog};
use crate::shared::{MAX_SECS, Reminder, STEP_SECS, Style, ratio, short_length};

/// 計時狀態在隔離 KV 中的鍵名。
pub const STATE_KV_KEY: &str = "pomodoro_state";
/// 每天專注分鐘數與番茄數在隔離 KV 中的鍵名。
pub const LOG_KV_KEY: &str = "pomodoro_history";
/// 卡片上調過的三種長度在隔離 KV 中的鍵名。
pub const LENGTHS_KV_KEY: &str = "pomodoro_lengths";
/// 階段結束提醒的排程 id。
pub const PHASE_END_NOTIFICATION_ID: &str = "phase-end";
/// 每組（長休息前）的番茄數。
const ROUNDS_PER_SET: u32 = 4;
/// 可被卡片動作改變的設定鍵：只在設定值與上次收到的不同時才套用。
const ACTION_MIRRORED_KEYS: &[&str] = &[
    "phase",
    "work_minutes",
    "short_break_minutes",
    "long_break_minutes",
];

/// 番茄鐘階段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PomodoroPhase {
    /// 專注
    Focus,
    /// 短休息
    ShortBreak,
    /// 長休息
    LongBreak,
}

impl PomodoroPhase {
    const ALL: [Self; 3] = [Self::Focus, Self::ShortBreak, Self::LongBreak];

    const fn index(self) -> usize {
        match self {
            Self::Focus => 0,
            Self::ShortBreak => 1,
            Self::LongBreak => 2,
        }
    }

    const fn title(self) -> &'static str {
        match self {
            Self::Focus => "專注",
            Self::ShortBreak => "短休息",
            Self::LongBreak => "長休息",
        }
    }

    const fn color(self) -> SemanticColor {
        match self {
            Self::Focus => SemanticColor::Accent,
            Self::ShortBreak => SemanticColor::Success,
            Self::LongBreak => SemanticColor::Warning,
        }
    }

    const fn next(self) -> Self {
        match self {
            Self::Focus => Self::ShortBreak,
            Self::ShortBreak => Self::LongBreak,
            Self::LongBreak => Self::Focus,
        }
    }

    /// 長度的最小值、最大值與卡片上每次調整的分鐘數。
    const fn range(self) -> (u32, u32, u32) {
        match self {
            Self::Focus => (5, 90, 5),
            Self::ShortBreak => (1, 30, 1),
            Self::LongBreak => (5, 60, 5),
        }
    }

    /// 待命時「−」「＋」的動作：對應各自的設定，管理中心會提示已在卡片上改過。
    const fn step_actions(self) -> (&'static str, &'static str) {
        match self {
            Self::Focus => ("work_less", "work_more"),
            Self::ShortBreak => ("short_less", "short_more"),
            Self::LongBreak => ("long_less", "long_more"),
        }
    }
}

/// 番茄鐘。
#[derive(Debug)]
pub struct PomodoroMode {
    phase: PomodoroPhase,
    /// 專注、短休息、長休息的分鐘數
    minutes: [u32; 3],
    remaining_secs: u32,
    running: bool,
    /// 計時中的結束時間點（UNIX ms）；剛按下開始、尚未收到第一次喚醒時為 `None`
    end_ms: Option<u64>,
    completed_sessions: u32,
    /// 這一次倒數比設定的長度多幾分鐘（計時中按「＋」「−」），專注紀錄要算進去
    extra_minutes: i32,
    config_memory: ConfigMemory,
    reminder: Reminder,
    /// 剛結束的階段：使用者按下任何操作前，標題改為「專注完成」／「休息結束」，
    /// 點通知回到卡片時一眼看得出剛剛發生了什麼
    finished: Option<PomodoroPhase>,
    log: DayLog,
}

impl Default for PomodoroMode {
    fn default() -> Self {
        Self {
            phase: PomodoroPhase::Focus,
            minutes: [25, 5, 15],
            remaining_secs: 25 * 60,
            running: false,
            end_ms: None,
            completed_sessions: 0,
            extra_minutes: 0,
            config_memory: ConfigMemory::default(),
            reminder: Reminder::new(PHASE_END_NOTIFICATION_ID),
            finished: None,
            log: DayLog::default(),
        }
    }
}

impl PomodoroMode {
    /// 目前階段剩餘秒數。
    #[must_use]
    pub const fn remaining_secs(&self) -> u32 {
        self.remaining_secs
    }

    /// 是否正在倒數計時。
    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.running
    }

    /// 計時中的結束時間點（UNIX ms）。
    #[must_use]
    pub const fn end_ms(&self) -> Option<u64> {
        self.end_ms
    }

    /// 已完成的專注番茄數。
    #[must_use]
    pub const fn completed_sessions(&self) -> u32 {
        self.completed_sessions
    }

    const fn minutes_of(&self, phase: PomodoroPhase) -> u32 {
        self.minutes[phase.index()]
    }

    const fn phase_secs(&self) -> u32 {
        self.minutes_of(self.phase) * 60
    }

    /// 停下來、停在完整長度：還沒開始。
    fn is_idle(&self) -> bool {
        !self.running && self.extra_minutes == 0 && self.remaining_secs >= self.phase_secs()
    }

    /// 這一次倒數的總長。
    fn run_secs(&self) -> u32 {
        let extra = i64::from(self.extra_minutes) * 60;
        let total = i64::from(self.phase_secs()) + extra;
        u32::try_from(total).unwrap_or(0).max(self.remaining_secs)
    }

    /// 還原卡片上的狀態與長度。上次執行留下的狀態優先於設定裡的起始階段；提醒在下一次喚醒時對齊。
    pub fn init(&mut self, config: &str) {
        self.apply_config(config);
        if let Some(raw) = host_kv_get(LENGTHS_KV_KEY) {
            let _ = self.restore_lengths(&raw);
        }
        if let Some(raw) = host_kv_get(STATE_KV_KEY) {
            let _ = self.restore_state(&raw);
        }
        if let Some(raw) = host_kv_get(LOG_KV_KEY) {
            self.log = DayLog::from_wire(&raw);
        }
    }

    /// 套用設定。階段與長度也能在卡片上改，只在設定值與上一次收到的不同時才套用
    /// （見 [`ConfigMemory`]）：宿主每次推送的都是完整設定，內容沒變的值不能蓋掉卡片上的調整。
    pub fn apply_config(&mut self, config: &str) {
        let first = self.config_memory.last_value("work_minutes").is_none();
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
        let was_idle = self.is_idle();
        let mut changed = false;
        for (key, text) in config.lines().filter_map(|line| line.split_once('=')) {
            let text = text.trim();
            let length = match key.trim() {
                "phase" => {
                    let target = match text {
                        "1" | "short_break" => PomodoroPhase::ShortBreak,
                        "2" | "long_break" => PomodoroPhase::LongBreak,
                        _ => PomodoroPhase::Focus,
                    };
                    if target != self.phase {
                        self.finished = None;
                        self.enter(target);
                        changed = true;
                    }
                    continue;
                }
                "work_minutes" => PomodoroPhase::Focus,
                "short_break_minutes" => PomodoroPhase::ShortBreak,
                "long_break_minutes" => PomodoroPhase::LongBreak,
                _ => continue,
            };
            if let Ok(minutes) = text.parse::<u32>() {
                let (min, max, _) = length.range();
                let minutes = minutes.clamp(min, max);
                if minutes != self.minutes[length.index()] {
                    self.minutes[length.index()] = minutes;
                    changed = true;
                }
            }
        }
        if !changed {
            return;
        }
        // 還沒開始的階段跟著新的長度；計時中與暫停中的這一次照原本的長度走完
        if was_idle && !self.running {
            self.remaining_secs = self.phase_secs();
        }
        if !first {
            self.persist();
            self.persist_lengths();
        }
    }

    /// 計時狀態的 KV 表示：`v1;階段;是否計時;剩餘秒數;結束時間點 ms（無則 0）;完成數`。
    #[must_use]
    pub fn persisted_state(&self) -> String {
        format!(
            "v1;{};{};{};{};{}",
            self.phase.index(),
            u8::from(self.running),
            self.remaining_secs,
            self.end_ms.unwrap_or(0),
            self.completed_sessions
        )
    }

    /// 從 KV 還原計時狀態；格式不符時回傳 `false` 並維持原狀。
    pub fn restore_state(&mut self, raw: &str) -> bool {
        let mut parts = raw.trim().split(';');
        if parts.next() != Some("v1") {
            return false;
        }
        let mut next = || parts.next().and_then(|p| p.trim().parse::<u64>().ok());
        let (Some(phase), Some(running), Some(remaining), Some(end_ms), Some(completed)) =
            (next(), next(), next(), next(), next())
        else {
            return false;
        };
        let Some(phase) = PomodoroPhase::ALL
            .into_iter()
            .find(|p| u64::try_from(p.index()).is_ok_and(|code| code == phase))
        else {
            return false;
        };
        self.phase = phase;
        self.running = running == 1;
        let total = self.run_secs_limit();
        self.remaining_secs = u32::try_from(remaining).unwrap_or(total).min(total);
        self.end_ms = (self.running && end_ms > 0).then_some(end_ms);
        self.completed_sessions = u32::try_from(completed).unwrap_or(0);
        true
    }

    /// 還原時剩餘秒數的上限：計時中或加過時間的這一次照存下來的走，待命時不超過設定的長度。
    fn run_secs_limit(&self) -> u32 {
        if self.running || self.extra_minutes != 0 {
            MAX_SECS
        } else {
            self.phase_secs()
        }
    }

    /// 三種長度的 KV 表示：`v1;專注;短休息;長休息;這一次多幾分鐘`。
    #[must_use]
    pub fn persisted_lengths(&self) -> String {
        let [focus, short, long] = self.minutes;
        format!("v1;{focus};{short};{long};{}", self.extra_minutes)
    }

    /// 從 KV 還原卡片上調過的長度；格式不符時回傳 `false` 並維持原狀。
    pub fn restore_lengths(&mut self, raw: &str) -> bool {
        let mut parts = raw.trim().split(';');
        if parts.next() != Some("v1") {
            return false;
        }
        let mut minutes = self.minutes;
        for (phase, slot) in PomodoroPhase::ALL.into_iter().zip(&mut minutes) {
            let (min, max, _) = phase.range();
            match parts.next().and_then(|p| p.trim().parse::<u32>().ok()) {
                Some(value) if (min..=max).contains(&value) => *slot = value,
                _ => return false,
            }
        }
        self.minutes = minutes;
        let extra = parts.next().and_then(|p| p.trim().parse::<i32>().ok());
        self.extra_minutes = extra.filter(|e| e.abs() < 24 * 60).unwrap_or(0);
        self.remaining_secs = self.phase_secs();
        true
    }

    /// 換上一份紀錄（示意內容與測試用）。
    pub(crate) fn set_log(&mut self, log: DayLog) {
        self.log = log;
    }

    fn persist(&self) {
        let _ = host_kv_set(STATE_KV_KEY, &self.persisted_state());
    }

    fn persist_lengths(&self) {
        let _ = host_kv_set(LENGTHS_KV_KEY, &self.persisted_lengths());
    }

    /// 停止計時並停在 `phase` 的完整長度。
    fn enter(&mut self, phase: PomodoroPhase) {
        if self.running {
            self.reminder.cancel();
        }
        self.phase = phase;
        self.running = false;
        self.end_ms = None;
        self.extra_minutes = 0;
        self.remaining_secs = self.phase_secs();
    }

    /// 「結束時通知」關閉：取消已經約好的提醒。
    pub fn cancel_reminder(&mut self) {
        if self.running {
            self.reminder.cancel();
        }
    }

    /// 專注結束後要進入的休息；`completed` 為包含這一顆的完成數。
    const fn break_after(completed: u32) -> PomodoroPhase {
        if completed % ROUNDS_PER_SET == 0 {
            PomodoroPhase::LongBreak
        } else {
            PomodoroPhase::ShortBreak
        }
    }

    /// 目前階段結束時的提醒內容。
    fn notice(&self) -> (&'static str, String) {
        if self.phase == PomodoroPhase::Focus {
            let next = Self::break_after(self.completed_sessions + 1);
            let minutes = self.minutes_of(next);
            ("專注結束", format!("做得好，休息 {minutes} 分鐘吧。"))
        } else {
            ("休息結束", "準備好開始下一輪專注了嗎？".to_string())
        }
    }

    /// 目前階段結束：專注結束累計一顆番茄並進入休息，休息結束回到專注；停止計時。
    /// 專注的紀錄記在結束的那一天，重新啟動後才發現已結束也一樣。
    fn finish_phase(&mut self, end_ms: u64, clock: &Clock) {
        self.reminder.forget();
        self.finished = Some(self.phase);
        self.running = false;
        let next = if self.phase == PomodoroPhase::Focus {
            let minutes = i64::from(self.minutes_of(self.phase)) + i64::from(self.extra_minutes);
            let minutes = u32::try_from(minutes).unwrap_or(0);
            self.log.add(clock.day_of(end_ms), minutes);
            let _ = host_kv_set(LOG_KV_KEY, &self.log.to_wire());
            self.completed_sessions = self.completed_sessions.saturating_add(1);
            Self::break_after(self.completed_sessions)
        } else {
            PomodoroPhase::Focus
        };
        let adjusted = self.extra_minutes != 0;
        self.enter(next);
        self.persist();
        if adjusted {
            self.persist_lengths();
        }
    }

    /// 系統時間被調整了 `step_ms`：結束的時間點跟著移動，剩餘時間不變。
    pub fn shift_clock(&mut self, step_ms: i64) {
        if let Some(end) = self.end_ms.filter(|_| self.running) {
            self.end_ms = Some(end.saturating_add_signed(step_ms));
            self.persist();
        }
    }

    /// 推進計時；畫面需要改變時回傳 `true`。
    pub fn on_wakeup(&mut self, now_ms: u64, clock: &Clock, notify: bool) -> bool {
        if !self.running {
            return false;
        }
        let from_now = |secs: u32| now_ms + u64::from(secs) * 1_000;
        let mut end_ms = if let Some(end) = self.end_ms {
            end
        } else {
            // 剛按下開始：以這次喚醒的時間定出結束時間點
            let end = from_now(self.remaining_secs);
            self.end_ms = Some(end);
            self.persist();
            end
        };
        if now_ms >= end_ms {
            // 提醒由宿主的排程送出（已到期，宿主正在或已經送出）
            self.finish_phase(end_ms, clock);
            return true;
        }
        let mut left = u32::try_from((end_ms - now_ms).div_ceil(1_000)).unwrap_or(u32::MAX);
        if left > self.remaining_secs {
            // 剩餘時間只會變少：變多表示系統時間往回調，從目前的剩餘時間接著倒數並改約提醒
            end_ms = from_now(self.remaining_secs);
            self.end_ms = Some(end_ms);
            left = self.remaining_secs;
            self.persist();
        }
        if notify {
            let (title, body) = self.notice();
            self.reminder.ensure(end_ms, || (title, body));
        }
        let changed = left != self.remaining_secs;
        self.remaining_secs = left;
        changed
    }

    /// 處理卡片上的動作；不是這個模式的動作回傳 `false`。
    pub fn on_action(&mut self, action: &str) -> bool {
        let steps = PomodoroPhase::ALL
            .into_iter()
            .flat_map(|p| {
                [
                    (p.step_actions().0, p, false),
                    (p.step_actions().1, p, true),
                ]
            })
            .find(|(id, _, _)| *id == action);
        let lengths = self.persisted_lengths();
        match action {
            "start_pause" => {
                if self.running {
                    self.reminder.cancel();
                }
                self.running = !self.running;
                // 開始：結束時間點由下一次喚醒決定；暫停：保留剩餘秒數
                self.end_ms = None;
            }
            "reset" => self.enter(self.phase),
            "switch_phase" => self.enter(self.phase.next()),
            "less" => self.adjust(false),
            "more" => self.adjust(true),
            _ => match steps {
                Some((_, phase, more)) => self.step_length(phase, more),
                None => return false,
            },
        }
        // 任何操作都表示使用者已看過完成提示
        self.finished = None;
        self.persist();
        if self.persisted_lengths() != lengths {
            self.persist_lengths();
        }
        true
    }

    /// 計時中與暫停時：這一次的剩餘時間 ±1 分鐘，不動設定。
    fn adjust(&mut self, more: bool) {
        if !self.can_adjust(more) {
            return;
        }
        let delta = u64::from(STEP_SECS) * 1_000;
        if more {
            self.remaining_secs += STEP_SECS;
            self.extra_minutes += 1;
            self.end_ms = self.end_ms.map(|end| end + delta);
        } else {
            self.remaining_secs -= STEP_SECS.min(self.remaining_secs);
            self.extra_minutes -= 1;
            self.end_ms = self.end_ms.map(|end| end - delta.min(end));
        }
    }

    fn can_adjust(&self, more: bool) -> bool {
        if more {
            self.remaining_secs + STEP_SECS <= MAX_SECS
        } else {
            self.remaining_secs > STEP_SECS
        }
    }

    /// 待命時：改某個階段的長度，正停在那個階段時時間立刻跟著變。
    fn step_length(&mut self, phase: PomodoroPhase, more: bool) {
        let was_idle = self.is_idle();
        let (min, max, step) = phase.range();
        let slot = &mut self.minutes[phase.index()];
        // 停在 5 的倍數上（設定可能是 27 這種值）
        *slot = if more {
            (*slot / step + 1) * step
        } else {
            (slot.div_ceil(step).max(1) - 1) * step
        }
        .clamp(min, max);
        if was_idle && phase == self.phase {
            self.remaining_secs = self.phase_secs();
        }
    }

    /// 標題：剛結束一個階段時是完成提示，否則是目前階段。
    const fn title_text(&self) -> &'static str {
        match self.finished {
            Some(PomodoroPhase::Focus) => "專注完成",
            Some(_) => "休息結束",
            None => self.phase.title(),
        }
    }

    /// 目前輪次（1 起算）：專注時是正在進行的這一輪，休息時是剛完成的那一輪。
    fn current_round(&self) -> u32 {
        let done = self.completed_sessions % ROUNDS_PER_SET;
        match self.phase {
            PomodoroPhase::Focus => done + 1,
            PomodoroPhase::ShortBreak => done.max(1),
            PomodoroPhase::LongBreak => ROUNDS_PER_SET,
        }
    }

    /// 狀態行；`round` 為真時寫出第幾輪（別處沒有寫的尺寸）。
    fn status_text(&self, clock: &Clock, round: bool) -> String {
        if self.finished.is_some() {
            return format!(
                "接下來{} {} 分鐘",
                self.phase.title(),
                self.minutes_of(self.phase)
            );
        }
        let state = if self.running {
            let end = self.end_ms.and_then(|end| clock.time_text(end));
            end.map_or_else(|| "計時中".to_string(), |time| format!("{time} 結束"))
        } else if self.is_idle() {
            if self.completed_sessions == 0
                && self.phase == PomodoroPhase::Focus
                && self.log.is_empty()
            {
                return "按 ▶ 開始第 1 輪".to_string();
            }
            "準備開始".to_string()
        } else {
            "已暫停".to_string()
        };
        if round {
            format!("第 {}/{ROUNDS_PER_SET} 輪 · {state}", self.current_round())
        } else {
            state
        }
    }

    fn face(&self, size: WidgetSize, style: Style, clock: &Clock) -> Face {
        let idle = self.is_idle();
        let (min, max, _) = self.phase.range();
        let minutes = self.minutes_of(self.phase);
        let (less, more) = if idle {
            self.phase.step_actions()
        } else {
            ("less", "more")
        };
        let steppers = (
            Key {
                action: less,
                icon: "minus",
                enabled: if idle {
                    minutes > min
                } else {
                    self.can_adjust(false)
                },
            },
            Key {
                action: more,
                icon: "plus",
                enabled: if idle {
                    minutes < max
                } else {
                    self.can_adjust(true)
                },
            },
        );
        let caption = match self.finished {
            // 2×1 大數字版的時間旁只剩三個字寬
            Some(PomodoroPhase::Focus) if size == WidgetSize::Short2x1 => "完成",
            Some(_) if size == WidgetSize::Short2x1 => "結束",
            _ => self.title_text(),
        };
        // 剛結束一個階段、等著使用者開始下一個：綠色的滿環，和暫停、計時中一眼分得出來
        let (color, title_color) = if self.finished.is_some() {
            (SemanticColor::Success, SemanticColor::Success)
        } else if idle || self.running {
            (self.phase.color(), SemanticColor::Secondary)
        } else {
            (SemanticColor::Secondary, SemanticColor::Secondary)
        };
        Face {
            style,
            title: self.title_text(),
            title_color,
            // 「專注完成」已經佔滿標題列
            tag: if self.finished.is_some() {
                String::new()
            } else {
                format!("{}/{ROUNDS_PER_SET}", self.current_round())
            },
            secs: self.remaining_secs,
            tenth: None,
            // 還沒開始是空環：整圈滿色看起來像已完成
            ratio: Some(if self.finished.is_some() {
                1.0
            } else if idle {
                0.0
            } else {
                ratio(self.remaining_secs, self.run_secs())
            }),
            color,
            icon: if self.phase == PomodoroPhase::Focus {
                "[tomato]"
            } else {
                "[coffee]"
            },
            caption,
            status: self.status_text(
                clock,
                matches!(size, WidgetSize::Medium4x2 | WidgetSize::Tall2x4),
            ),
            second: if self.finished.is_some() {
                format!("已完成 {} 顆番茄", self.completed_sessions)
            } else {
                self.next_text()
            },
            length: if idle {
                format!("{minutes} 分鐘")
            } else {
                format!("共 {}", short_length(self.run_secs()))
            },
            running: self.running,
            can_reset: !idle,
            steppers: Some(steppers),
            right: Some(Key {
                action: "switch_phase",
                icon: "next",
                enabled: true,
            }),
        }
    }

    /// 依尺寸與風格排版。
    #[must_use]
    pub fn render(&self, size: WidgetSize, style: Style, clock: &Clock) -> UiNode {
        self.face(size, style, clock)
            .render(size, |c| self.details(c, size, clock))
    }
}

#[cfg(test)]
mod tests;
