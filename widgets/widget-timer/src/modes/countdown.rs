//! 倒數計時：時間直接在卡片上調，結束後停在「時間到」直到使用者按任何鍵。
//!
//! 計時以「結束時間點」為準，狀態存在隔離 KV；重新啟動後接著倒數，期間已經到了就停在「時間到」。
//! 結束提醒只由宿主排程送出，不會重複。

#![forbid(unsafe_code)]

use std::fmt::Write as _;

use deskkit_sdk::time::LocalDateTime;
use deskkit_sdk::{
    FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize, host_kv_get, host_kv_set,
    time_text::parse_duration,
};

use crate::canvas::{Canvas, Rect};
use crate::frame::{Face, Key, hint, note, plain_key};
use crate::history::{Clock, DayLog, minutes_text};
use crate::sections::{heading, rule, stats};
use crate::shared::{
    MAX_SECS, Reminder, STEP_SECS, Style, clock_text, label, left_text, length_text, ratio, setting,
};

/// 狀態在隔離 KV 中的鍵名。
pub const STATE_KV_KEY: &str = "timer_countdown";
/// 每天次數與分鐘數在隔離 KV 中的鍵名。
pub const LOG_KV_KEY: &str = "timer_log";
/// 結束提醒的排程 id。
pub const END_NOTIFICATION_ID: &str = "countdown-end";

/// 第一次使用的長度。
const DEFAULT_SECS: u32 = 5 * 60;
/// 在卡片上最短可以調到多少。
const MIN_SECS: u32 = 60;
/// 記得最近幾次。
const KEEP_RECENT: usize = 5;
/// 常用時間最多幾個。
const MAX_PRESETS: usize = 6;
/// 常用時間的預設值（分鐘）。
const DEFAULT_PRESETS: [u32; MAX_PRESETS] = [5, 10, 15, 25, 45, 60];
/// 「再計時一次」的動作，依序對應最近的紀錄。
const RECENT_ACTIONS: [&str; KEEP_RECENT] =
    ["recent:0", "recent:1", "recent:2", "recent:3", "recent:4"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Running,
    Paused,
    Done,
}

/// 一次跑完的計時。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Recent {
    secs: u32,
    end_ms: u64,
}

/// 倒數計時。
#[derive(Debug)]
pub struct Countdown {
    /// 設定的長度
    set_secs: u32,
    phase: Phase,
    remaining_secs: u32,
    /// 這一次的總長（計時中按「−」「＋」會跟著變）
    total_secs: u32,
    /// 計時中的結束時間點；剛按下開始、還沒收到喚醒時為 `None`。結束後為實際結束的時間點
    end_ms: Option<u64>,
    recent: Vec<Recent>,
    log: DayLog,
    /// 最近一次有紀錄的那一天，以及當天最長的一次（秒）
    longest: (i64, u32),
    /// 從來沒有操作過
    fresh: bool,
    presets: Vec<u32>,
    reminder: Reminder,
}

impl Default for Countdown {
    fn default() -> Self {
        Self {
            set_secs: DEFAULT_SECS,
            phase: Phase::Idle,
            remaining_secs: DEFAULT_SECS,
            total_secs: DEFAULT_SECS,
            end_ms: None,
            recent: Vec::new(),
            log: DayLog::default(),
            longest: (0, 0),
            fresh: true,
            presets: DEFAULT_PRESETS.to_vec(),
            reminder: Reminder::new(END_NOTIFICATION_ID),
        }
    }
}

impl Countdown {
    /// 從 KV 還原，並套用設定。
    pub fn init(&mut self, config: &str) {
        self.apply_config(config);
        if let Some(raw) = host_kv_get(STATE_KV_KEY) {
            let _ = self.restore(&raw);
        }
        if let Some(raw) = host_kv_get(LOG_KV_KEY) {
            self.log = DayLog::from_wire(&raw);
        }
    }

    /// 套用設定；目前只有常用時間。
    pub fn apply_config(&mut self, config: &str) {
        if let Some(raw) = setting(config, "presets") {
            self.presets = parse_presets(raw);
        }
    }

    /// 計時中的結束時間點。
    #[must_use]
    pub fn end_ms(&self) -> Option<u64> {
        self.end_ms.filter(|_| self.is_running())
    }

    /// 是否正在倒數。
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.phase == Phase::Running
    }

    /// 剩餘秒數。
    #[must_use]
    pub const fn remaining_secs(&self) -> u32 {
        self.remaining_secs
    }

    fn is_active(&self) -> bool {
        matches!(self.phase, Phase::Running | Phase::Paused)
    }

    /// `v1;設定秒數;狀態;剩餘秒數;結束時間點 ms;最近(秒@結束 ms,…);這次總長;最長一次的日期:秒數`。
    #[must_use]
    pub fn wire(&self) -> String {
        let phase = match self.phase {
            Phase::Idle => 0,
            Phase::Running => 1,
            Phase::Paused => 2,
            Phase::Done => 3,
        };
        let mut recent = String::new();
        for (index, item) in self.recent.iter().enumerate() {
            let comma = if index > 0 { "," } else { "" };
            let _ = write!(recent, "{comma}{}@{}", item.secs, item.end_ms);
        }
        format!(
            "v1;{};{phase};{};{};{recent};{};{}:{}",
            self.set_secs,
            self.remaining_secs,
            self.end_ms.unwrap_or(0),
            self.total_secs,
            self.longest.0,
            self.longest.1
        )
    }

    /// 從 KV 還原；看不懂時回傳 `false` 並維持原狀。
    pub fn restore(&mut self, raw: &str) -> bool {
        let parts: Vec<&str> = raw.trim().split(';').collect();
        let number = |index: usize| parts.get(index).and_then(|p| p.trim().parse::<u64>().ok());
        let secs = |index: usize| {
            number(index)
                .and_then(|v| u32::try_from(v).ok())
                .filter(|v| *v <= MAX_SECS)
        };
        let (Some(&"v1"), Some(set), Some(phase), Some(remaining), Some(end_ms)) =
            (parts.first(), secs(1), number(2), secs(3), number(4))
        else {
            return false;
        };
        let phase = match phase {
            0 => Phase::Idle,
            1 => Phase::Running,
            2 => Phase::Paused,
            3 => Phase::Done,
            _ => return false,
        };
        if set == 0 || (remaining == 0 && phase != Phase::Done) {
            return false;
        }
        self.phase = phase;
        self.set_secs = set;
        self.remaining_secs = remaining;
        self.end_ms = (end_ms > 0).then_some(end_ms);
        self.total_secs = secs(6).filter(|t| *t > 0).unwrap_or(set);
        self.recent = parts
            .get(5)
            .map(|list| list.split(',').filter_map(parse_recent).collect())
            .unwrap_or_default();
        self.recent.truncate(KEEP_RECENT);
        self.longest = parts
            .get(7)
            .and_then(|p| p.split_once(':'))
            .and_then(|(day, secs)| Some((day.parse().ok()?, secs.parse().ok()?)))
            .unwrap_or_default();
        self.fresh = false;
        true
    }

    /// 換上一份紀錄（示意內容用）。
    pub(crate) fn set_log(&mut self, log: DayLog) {
        self.log = log;
    }

    fn persist(&self) {
        let _ = host_kv_set(STATE_KV_KEY, &self.wire());
    }

    /// 停止計時，回到設定的長度。
    fn back_to_idle(&mut self) {
        if self.is_running() {
            self.reminder.cancel();
        }
        self.phase = Phase::Idle;
        self.remaining_secs = self.set_secs;
        self.total_secs = self.set_secs;
        self.end_ms = None;
    }

    fn start(&mut self, secs: u32) {
        self.remaining_secs = secs;
        self.total_secs = secs;
        self.phase = Phase::Running;
        self.end_ms = None;
    }

    /// 處理卡片上的動作；不是這個模式的動作回傳 `false`。
    pub fn on_action(&mut self, action: &str, payload: Option<&str>) -> bool {
        match action {
            "start_pause" => match self.phase {
                Phase::Running => {
                    self.reminder.cancel();
                    self.phase = Phase::Paused;
                    self.end_ms = None;
                }
                Phase::Paused => {
                    self.phase = Phase::Running;
                    self.end_ms = None;
                }
                Phase::Idle | Phase::Done => self.start(self.set_secs),
            },
            "reset" => self.back_to_idle(),
            "less" => self.step(false),
            "more" => self.step(true),
            "set_time" => {
                let Some(Ok(secs)) = payload.map(parse_duration) else {
                    return false;
                };
                self.set_time(secs);
            }
            _ => {
                if let Some(minutes) = action.strip_prefix("preset:") {
                    let Ok(minutes) = minutes.parse::<u32>() else {
                        return false;
                    };
                    if self.is_active() || minutes == 0 {
                        return false;
                    }
                    self.set_secs = minutes.saturating_mul(60).min(MAX_SECS);
                    self.back_to_idle();
                } else if let Some(index) = RECENT_ACTIONS.iter().position(|a| *a == action) {
                    let Some(recent) = self.recent.get(index).filter(|_| !self.is_active()) else {
                        return false;
                    };
                    self.set_secs = recent.secs;
                    self.start(self.set_secs);
                } else {
                    return false;
                }
            }
        }
        self.fresh = false;
        self.persist();
        true
    }

    /// 輸入的時間：正在計時或暫停時改這一次剩下的時間，其餘改設定的長度。
    fn set_time(&mut self, secs: u32) {
        self.set_secs = secs;
        if self.is_active() {
            self.remaining_secs = secs;
            self.total_secs = secs;
            // 結束時間點由下一次喚醒定出，提醒也在那時改約
            self.end_ms = None;
        } else {
            self.back_to_idle();
        }
    }

    fn step(&mut self, more: bool) {
        if !self.can_step(more) {
            return;
        }
        if self.is_active() {
            let change = |value: u32| {
                if more {
                    value + STEP_SECS
                } else {
                    value - STEP_SECS.min(value)
                }
            };
            self.remaining_secs = change(self.remaining_secs);
            self.total_secs = change(self.total_secs).max(self.remaining_secs);
            let delta = u64::from(STEP_SECS) * 1_000;
            self.end_ms = self.end_ms.map(|end| {
                if more {
                    end + delta
                } else {
                    end - delta.min(end)
                }
            });
            return;
        }
        // 一小時以內每次 1 分鐘，以上每次 5 分鐘
        let hour = 3600;
        self.set_secs = if more {
            let step = if self.set_secs < hour { 60 } else { 300 };
            (self.set_secs + step).min(MAX_SECS)
        } else {
            let step = if self.set_secs <= hour { 60 } else { 300 };
            (self.set_secs - step.min(self.set_secs)).max(MIN_SECS)
        };
        self.back_to_idle();
    }

    fn can_step(&self, more: bool) -> bool {
        match (self.is_active(), more) {
            (true, true) => self.remaining_secs + STEP_SECS <= MAX_SECS,
            (true, false) => self.remaining_secs > STEP_SECS,
            (false, true) => self.set_secs < MAX_SECS,
            (false, false) => self.set_secs > MIN_SECS,
        }
    }

    /// 系統時間被調整了 `step_ms`：結束的時間點跟著移動，剩餘時間不變。
    pub fn shift_clock(&mut self, step_ms: i64) {
        if let Some(end) = self.end_ms.filter(|_| self.is_running()) {
            self.end_ms = Some(end.saturating_add_signed(step_ms));
            self.persist();
        }
    }

    /// 推進計時；畫面需要改變時回傳 `true`。
    pub fn on_wakeup(&mut self, now_ms: u64, clock: &Clock, notify: bool) -> bool {
        if !self.is_running() {
            return false;
        }
        let from_now = |secs: u32| now_ms + u64::from(secs) * 1_000;
        let mut end_ms = if let Some(end) = self.end_ms {
            end
        } else {
            let end = from_now(self.remaining_secs);
            self.end_ms = Some(end);
            self.persist();
            end
        };
        if now_ms >= end_ms {
            self.finish(end_ms, clock);
            return true;
        }
        let mut left = u32::try_from((end_ms - now_ms).div_ceil(1_000)).unwrap_or(u32::MAX);
        if left > self.remaining_secs {
            // 剩餘時間只會變少：變多表示系統時間往回調，從目前的剩餘時間接著倒數
            end_ms = from_now(self.remaining_secs);
            self.end_ms = Some(end_ms);
            left = self.remaining_secs;
            self.persist();
        }
        if notify {
            let total = self.total_secs;
            self.reminder.ensure(end_ms, || {
                ("時間到", format!("{}的計時結束了。", length_text(total)))
            });
        }
        let changed = left != self.remaining_secs;
        self.remaining_secs = left;
        changed
    }

    /// 「結束時通知」關閉：取消已經約好的提醒。
    pub fn cancel_reminder(&mut self) {
        if self.is_running() {
            self.reminder.cancel();
        }
    }

    fn finish(&mut self, end_ms: u64, clock: &Clock) {
        self.reminder.forget();
        self.phase = Phase::Done;
        self.remaining_secs = 0;
        self.end_ms = Some(end_ms);
        let secs = self.total_secs;
        self.recent.retain(|r| r.secs != secs);
        self.recent.insert(0, Recent { secs, end_ms });
        self.recent.truncate(KEEP_RECENT);
        let day = clock.day_of(end_ms);
        self.log.add(day, (secs + 30) / 60);
        self.longest = if self.longest.0 == day {
            (day, self.longest.1.max(secs))
        } else {
            (day, secs)
        };
        self.persist();
        let _ = host_kv_set(LOG_KV_KEY, &self.log.to_wire());
    }

    /// `day` 當天最長的一次（秒）；沒有另外記下時由最近的紀錄得出。
    fn longest_on(&self, day: i64, clock: &Clock) -> u32 {
        let noted = (self.longest.0 == day).then_some(self.longest.1);
        let recent = self.recent.iter().filter(|r| clock.day_of(r.end_ms) == day);
        recent.map(|r| r.secs).chain(noted).max().unwrap_or(0)
    }

    fn ends_text(&self, clock: &Clock) -> Option<String> {
        Some(format!("{} 結束", clock.time_text(self.end_ms?)?))
    }

    fn face(&self, size: WidgetSize, style: Style, clock: &Clock) -> Face {
        let tall = size == WidgetSize::Tall2x4;
        let total = format!("共 {}", length_text(self.total_secs));
        let ends = self.ends_text(clock);
        let last = self.recent.first().and_then(|r| when_text(r.end_ms, clock));
        let last = last.map(|t| format!("上次：{t}")).unwrap_or_default();
        let join = |a: String, b: &str| {
            if a.is_empty() {
                b.to_string()
            } else {
                format!("{a} · {b}")
            }
        };
        let (title, caption, status, second) = match self.phase {
            Phase::Idle if self.fresh => ("倒數計時", "倒數", "按 ▶ 開始".to_string(), last),
            Phase::Idle if tall => ("倒數計時", "倒數", total, last),
            Phase::Idle => ("倒數計時", "倒數", "準備開始".to_string(), last),
            Phase::Running => (
                "倒數計時",
                "倒數",
                ends.unwrap_or_else(|| "計時中".to_string()),
                total,
            ),
            // 其他尺寸的「剩 N 分」寫在「−」左邊
            Phase::Paused if tall => (
                "已暫停",
                "已暫停",
                join(left_text(self.remaining_secs), &total),
                last,
            ),
            Phase::Paused => ("已暫停", "已暫停", total, last),
            Phase::Done if tall => (
                "時間到",
                "時間到",
                join(ends.unwrap_or_default(), &length_text(self.total_secs)),
                String::new(),
            ),
            Phase::Done => (
                "時間到",
                "時間到",
                join(ends.unwrap_or_default(), &total),
                String::new(),
            ),
        };
        let key = |action, icon, more| Key {
            action,
            icon,
            enabled: self.can_step(more),
        };
        Face {
            style,
            title,
            tag: String::new(),
            secs: self.remaining_secs,
            tenth: None,
            ratio: Some(match self.phase {
                Phase::Idle => 0.0,
                Phase::Done => 1.0,
                Phase::Running | Phase::Paused => ratio(self.remaining_secs, self.total_secs),
            }),
            color: SemanticColor::Accent,
            icon: "[timer]",
            caption,
            status,
            second,
            length: if self.is_active() {
                left_text(self.remaining_secs)
            } else {
                length_text(self.set_secs)
            },
            running: self.is_running(),
            can_reset: self.phase != Phase::Idle,
            steppers: Some((key("less", "minus", false), key("more", "plus", true))),
            right: None,
        }
    }

    /// 依尺寸與風格排版。
    #[must_use]
    pub fn render(&self, size: WidgetSize, style: Style, clock: &Clock) -> UiNode {
        let face = self.face(size, style, clock);
        face.render(size, |c| match size {
            WidgetSize::Tall2x4 => {
                heading(c, (0.0, 172.0, 128.0), "常用（分鐘）", None);
                self.preset_keys(c, (0.0, 194.0), 3, (40.0, 30.0), 4.0);
            }
            WidgetSize::Large4x4 => {
                heading(c, (0.0, 119.0, 144.0), "常用（分鐘）", None);
                self.preset_keys(c, (0.0, 142.0), 3, (44.0, 42.0), 6.0);
                let today = clock.today().map(|day| self.log.on(day));
                let summary = match today.filter(|d| d.count > 0) {
                    Some(d) => format!("今天 {} 次 · 共 {}", d.count, minutes_text(d.minutes)),
                    None => "今天還沒有計時".to_string(),
                };
                c.put(Rect::new(0.0, 238.0, 144.0, 18.0), hint(summary));
                c.put(Rect::new(152.0, 120.0, 1.0, 136.0), UiNode::v_divider());
                heading(c, (160.0, 119.0, 144.0), "最近", None);
                self.recent_rows(c, (160.0, 142.0, 144.0), 38.0, 3, clock);
            }
            WidgetSize::XLarge6x4 => {
                heading(c, (172.0, 0.0, 308.0), "常用（分鐘）", None);
                self.preset_keys(c, (172.0, 22.0), 6, (48.0, 30.0), 4.0);
                rule(c, 172.0, 62.0, 308.0);
                heading(c, (172.0, 71.0, 308.0), "最近", None);
                self.recent_rows(c, (172.0, 92.0, 308.0), 30.0, 5, clock);
                rule(c, 172.0, 248.0, 308.0);
                let day = clock.today().unwrap_or(0);
                let today = self.log.on(day);
                let longest = self.longest_on(day, clock);
                let items = [
                    (today.count.to_string(), "今天次數"),
                    (minutes_text(today.minutes), "今天總長"),
                    (
                        if longest > 0 {
                            length_text(longest)
                        } else {
                            "—".to_string()
                        },
                        "最長一次",
                    ),
                ];
                stats(c, (172.0, 260.0, 308.0), &items);
            }
            _ => {}
        })
    }

    /// 常用時間鍵：待命時點一下就改成那個長度；計時中位置不變、不能點，避免蓋掉正在跑的時間。
    fn preset_keys(
        &self,
        c: &mut Canvas,
        (left, top): (f32, f32),
        columns: usize,
        (width, height): (f32, f32),
        gap: f32,
    ) {
        let (mut x, mut y) = (left, top);
        for (index, minutes) in self.presets.iter().enumerate() {
            if index > 0 && index % columns == 0 {
                (x, y) = (left, y + height + gap);
            }
            let chosen = minutes * 60 == self.set_secs;
            let icon = match (self.is_active(), chosen) {
                (true, _) => Some(":disabled".to_string()),
                (false, true) => Some(":primary".to_string()),
                (false, false) => None,
            };
            let key = UiNode::Button {
                action_id: format!("preset:{minutes}"),
                label: minutes.to_string(),
                icon,
            };
            c.put(Rect::new(x, y, width, height), key.with_size_hint(height));
            x += width + gap;
        }
    }

    /// 最近跑完的計時，按 ▶ 直接再跑一次。
    fn recent_rows(
        &self,
        c: &mut Canvas,
        (x, y, width): (f32, f32, f32),
        pitch: f32,
        count: usize,
        clock: &Clock,
    ) {
        if self.recent.is_empty() {
            let text = label(
                "還沒有計時紀錄",
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Tertiary,
            );
            c.put(Rect::new(x, y + 4.0, width, 17.0), text);
            return;
        }
        let wide = width > 200.0;
        let time_width = if wide { 78.0 } else { 54.0 };
        let mut top = y + (pitch - 30.0) * 0.5;
        for (recent, action) in self.recent.iter().take(count).zip(RECENT_ACTIONS) {
            c.put(
                Rect::new(x, top, time_width, 30.0),
                label(clock_text(recent.secs), 13.0, 500, SemanticColor::Primary),
            );
            let mut when = when_text(recent.end_ms, clock).unwrap_or_default();
            if wide && !when.is_empty() {
                when.push_str(" 結束");
            }
            let when_rect = Rect::new(x + time_width, top, width - time_width - 32.0, 30.0);
            c.put(when_rect, if wide { note(when) } else { hint(when) });
            let key = Key {
                action,
                icon: "play",
                enabled: !self.is_active(),
            };
            c.put(
                Rect::new(x + width - 30.0, top, 30.0, 30.0),
                plain_key(key, 30.0),
            );
            top += pitch;
        }
    }
}

/// 結束的日期與時刻：「今天 14:35」「昨天 21:40」「12/22 16:10」；不知道時區就不寫。
fn when_text(at_ms: u64, clock: &Clock) -> Option<String> {
    let time = clock.time_text(at_ms)?;
    let day = clock.day_of(at_ms);
    Some(match clock.today().map(|today| today - day) {
        Some(0) => format!("今天 {time}"),
        Some(1) => format!("昨天 {time}"),
        _ => {
            let local = LocalDateTime::from_unix_ms(at_ms, clock.offset_min?);
            format!("{}/{} {time}", local.month, local.day)
        }
    })
}

fn parse_recent(item: &str) -> Option<Recent> {
    let (secs, end) = item.split_once('@')?;
    let secs = secs
        .trim()
        .parse()
        .ok()
        .filter(|s| (1..=MAX_SECS).contains(s))?;
    Some(Recent {
        secs,
        end_ms: end.trim().parse().ok()?,
    })
}

/// 設定裡的常用時間：以逗號、頓號或空白分開的分鐘數，去掉重複與不合法的，最多 6 個；一個都沒有時用預設值。
fn parse_presets(raw: &str) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    for part in raw.split([',', '，', '、', ' ']) {
        let Ok(minutes) = part.trim().parse::<u32>() else {
            continue;
        };
        if (1..=MAX_SECS / 60).contains(&minutes) && !out.contains(&minutes) {
            out.push(minutes);
        }
    }
    out.truncate(MAX_PRESETS);
    if out.is_empty() {
        out.extend(DEFAULT_PRESETS);
    }
    out
}

#[cfg(test)]
mod tests;
