//! 鬧鐘的資料與排程：清單、下一次響的時間、宿主回報的結果。不碰畫面。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use deskkit_sdk::time::LocalDateTime;
use deskkit_sdk::{ClickAction, Notification, NotifyEvent, NotifyOutcome, Urgency};

/// 一張卡片最多幾個鬧鐘（宿主每個實例最多 8 個排程）。
pub const MAX_ALARMS: usize = 8;
/// 標籤最多幾個字。
pub const MAX_LABEL_CHARS: usize = 12;
/// 每天。
pub const EVERY_DAY: u8 = 0b111_1111;
/// 週一到週五。
pub const WORKDAYS: u8 = 0b001_1111;
/// 週六與週日。
pub const WEEKEND: u8 = 0b110_0000;
/// 一週的星期字，由週一起算。
pub const WEEKDAYS: [&str; 7] = ["一", "二", "三", "四", "五", "六", "日"];

const MINUTE_MS: u64 = 60_000;
const DAY_MS: u64 = 86_400_000;
/// 電腦晚了多久醒來就不再響（宿主的逾時）。
const EXPIRES_SECS: u32 = 300;
/// 過了這麼久宿主都沒有回報：當作沒有響。
const SILENT_MISS_MS: u64 = 330_000;
/// 一次排好最近的幾次響鈴（宿主每個實例的上限）。
const PLAN_LEN: usize = 8;
/// 剛響過的鬧鐘多久內不重複響：時差改變、秋季時鐘往回撥時，同一個時刻會再出現一次。
const REPEAT_GUARD_MS: u64 = 2 * 3_600_000;

/// 一個鬧鐘。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alarm {
    /// 識別碼（不重複使用）
    pub id: u32,
    /// 時（0–23）
    pub hour: u8,
    /// 分（0–59）
    pub minute: u8,
    /// 星期遮罩：位元 0 = 週一 … 6 = 週日；0 = 只響一次
    pub days: u8,
    /// 是否開啟
    pub on: bool,
    /// 標籤；可為空
    pub label: String,
}

impl Alarm {
    /// 重複方式的說明。
    #[must_use]
    pub fn repeat_text(&self) -> String {
        match self.days {
            0 => "只響一次".to_string(),
            EVERY_DAY => "每天".to_string(),
            WORKDAYS => "平日".to_string(),
            WEEKEND => "週末".to_string(),
            days => {
                let picked: String = (0..7)
                    .filter(|i| days & (1 << i) != 0)
                    .map(|i| WEEKDAYS[i])
                    .collect();
                format!("週{picked}")
            }
        }
    }

    fn row(&self) -> String {
        format!(
            "{};{};{};{};{};{}",
            self.id,
            self.hour,
            self.minute,
            self.days,
            u8::from(self.on),
            self.label
        )
    }

    fn parse(row: &str) -> Option<Self> {
        let mut f = row.splitn(6, ';');
        let mut number = || f.next()?.trim().parse::<u32>().ok();
        let (id, hour, minute) = (number()?, number()?, number()?);
        let (days, on) = (number()?, number()?);
        if hour > 23 || minute > 59 || days > u32::from(EVERY_DAY) {
            return None;
        }
        Some(Self {
            id,
            hour: u8::try_from(hour).ok()?,
            minute: u8::try_from(minute).ok()?,
            days: u8::try_from(days).ok()?,
            on: on != 0,
            label: clean_label(f.next().unwrap_or_default()),
        })
    }
}

/// 標籤去掉分隔字元與控制字元，並限制長度。
#[must_use]
pub fn clean_label(text: &str) -> String {
    let kept: String = text
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, ';' | '|'))
        .collect();
    kept.trim().chars().take(MAX_LABEL_CHARS).collect()
}

/// 解析清單：一行（或以 `|` 分隔的一段）一個鬧鐘，讀不懂的略過。
#[must_use]
pub fn parse_alarms(text: &str) -> Vec<Alarm> {
    let mut alarms: Vec<Alarm> = Vec::new();
    for alarm in text.split(['\n', '|']).filter_map(Alarm::parse) {
        if alarms.len() < MAX_ALARMS && alarms.iter().all(|a| a.id != alarm.id) {
            alarms.push(alarm);
        }
    }
    alarms
}

/// 本機時區：目前的時差，以及接下來的一次變動（日光節約）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Zone {
    /// 目前的時差（分鐘）
    pub offset: i32,
    /// 下一次變動：(時間 UNIX ms, 之後的時差)
    pub next: Option<(u64, i32)>,
}

impl Zone {
    /// 換成當地時間。
    #[must_use]
    pub fn local(&self, unix_ms: u64) -> LocalDateTime {
        let offset = match self.next {
            Some((change, after)) if unix_ms >= change => after,
            _ => self.offset,
        };
        LocalDateTime::from_unix_ms(unix_ms, offset)
    }

    /// 當地第 `day` 天幾點幾分是什麼時候。春季跳過的時刻在變動的那一刻響，秋季重複的時刻取第一次。
    #[must_use]
    pub fn at(&self, day: i64, hour: u8, minute: u8) -> u64 {
        let wall = day * 1_440 + i64::from(hour) * 60 + i64::from(minute);
        let with = |offset: i32| u64::try_from(wall - i64::from(offset)).unwrap_or(0) * MINUTE_MS;
        let before = with(self.offset);
        match self.next {
            Some((change, after)) if before >= change => with(after).max(change),
            _ => before,
        }
    }
}

/// 一次預定的響鈴（同一分鐘的鬧鐘合成一次）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ring {
    /// 宿主的排程 id
    pub id: String,
    /// 響的時間（稍後提醒為新的時間）
    pub at: u64,
    /// 原本的時間
    pub base: u64,
    /// 是否為稍後提醒
    pub snoozed: bool,
    /// 包含哪些鬧鐘
    pub alarms: Vec<u32>,
}

impl Ring {
    fn row(&self) -> String {
        let ids: Vec<String> = self.alarms.iter().map(u32::to_string).collect();
        format!(
            "{};{};{};{};{}",
            self.id,
            self.at,
            self.base,
            u8::from(self.snoozed),
            ids.join(",")
        )
    }

    fn parse(row: &str) -> Option<Self> {
        let mut f = row.split(';');
        Some(Self {
            id: f.next().filter(|id| !id.is_empty())?.to_string(),
            at: f.next()?.parse().ok()?,
            base: f.next()?.parse().ok()?,
            snoozed: f.next()? == "1",
            alarms: f
                .next()?
                .split(',')
                .filter_map(|n| n.parse().ok())
                .collect(),
        })
    }
}

/// 要標在清單上的結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    /// 沒有響，原因不明（關機、`DeskKit` 沒有執行、通知被關閉）
    Missed,
    /// 該響的時候電腦在睡眠
    Asleep,
    /// 響過但沒有人理會
    Unanswered,
    /// 正在玩全螢幕遊戲，沒有響
    InGame,
}

impl Note {
    /// 沒有響（不論原因）。
    const fn is_miss(self) -> bool {
        matches!(self, Self::Missed | Self::Asleep | Self::InGame)
    }
}

/// 重新排程要做的事。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlanChange {
    /// 要取消的排程 id
    pub cancel: Vec<String>,
    /// 要排的響鈴（內容相同時宿主不會重做）
    pub schedule: Vec<Ring>,
}

/// 清單與排程的全部狀態。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Book {
    alarms: Vec<Alarm>,
    /// 用過的最大識別碼
    last_id: u32,
    /// 處理過的最後一筆宿主結果
    seq: u64,
    plan: Vec<Ring>,
    /// 正在響的（最新的在最後）
    ringing: Vec<Ring>,
    notes: BTreeMap<u32, (Note, u64)>,
    /// 每個鬧鐘上一次響的時間
    rang: BTreeMap<u32, u64>,
    /// 「電腦睡眠或關機時不會響」已經顯示過
    pub hint_shown: bool,
}

impl Book {
    /// 以現成的清單建立（示意資料）。
    #[must_use]
    pub fn with_alarms(alarms: Vec<Alarm>) -> Self {
        let mut book = Self {
            last_id: alarms.iter().map(|a| a.id).max().unwrap_or(0),
            alarms,
            hint_shown: true,
            ..Self::default()
        };
        book.sort();
        book
    }

    /// 由保存的內容建立。
    #[must_use]
    pub fn load(alarms: &str, state: &str) -> Self {
        let mut book = Self::with_alarms(parse_alarms(alarms));
        book.hint_shown = false;
        for line in state.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let mut f = value.split(';');
            match key {
                "seq" => book.seq = value.parse().unwrap_or(0),
                "last_id" => book.last_id = book.last_id.max(value.parse().unwrap_or(0)),
                "hint" => book.hint_shown = value == "1",
                "plan" => book.plan.extend(Ring::parse(value)),
                "ringing" => book.ringing.extend(Ring::parse(value)),
                "rang" | "missed" | "asleep" | "unanswered" | "game" => {
                    let id = f.next().and_then(|v| v.parse::<u32>().ok());
                    let at = f.next().and_then(|v| v.parse::<u64>().ok());
                    let Some((id, at)) = id.zip(at) else { continue };
                    match key {
                        "rang" => drop(book.rang.insert(id, at)),
                        "missed" => drop(book.notes.insert(id, (Note::Missed, at))),
                        "asleep" => drop(book.notes.insert(id, (Note::Asleep, at))),
                        "game" => drop(book.notes.insert(id, (Note::InGame, at))),
                        _ => drop(book.notes.insert(id, (Note::Unanswered, at))),
                    }
                }
                _ => {}
            }
        }
        book
    }

    /// 清單的保存內容。
    #[must_use]
    pub fn alarms_text(&self) -> String {
        let rows: Vec<String> = self.alarms.iter().map(Alarm::row).collect();
        rows.join("\n")
    }

    /// 排程與結果的保存內容。
    #[must_use]
    pub fn state_text(&self) -> String {
        let mut lines = vec![
            format!("seq={}", self.seq),
            format!("last_id={}", self.last_id),
            format!("hint={}", u8::from(self.hint_shown)),
        ];
        lines.extend(self.plan.iter().map(|r| format!("plan={}", r.row())));
        lines.extend(self.ringing.iter().map(|r| format!("ringing={}", r.row())));
        lines.extend(self.rang.iter().map(|(id, at)| format!("rang={id};{at}")));
        lines.extend(self.notes.iter().map(|(id, (note, at))| {
            let key = match note {
                Note::Missed => "missed",
                Note::Asleep => "asleep",
                Note::Unanswered => "unanswered",
                Note::InGame => "game",
            };
            format!("{key}={id};{at}")
        }));
        lines.join("\n")
    }

    /// 依幾點幾分排好的清單。
    #[must_use]
    pub fn alarms(&self) -> &[Alarm] {
        &self.alarms
    }

    /// 取出一個鬧鐘。
    #[must_use]
    pub fn get(&self, id: u32) -> Option<&Alarm> {
        self.alarms.iter().find(|a| a.id == id)
    }

    /// 正在響的（最新的一次）。
    #[must_use]
    pub fn ringing(&self) -> Option<&Ring> {
        self.ringing.last()
    }

    /// 這個鬧鐘要標示的結果與原本的時間。
    #[must_use]
    pub fn note(&self, id: u32) -> Option<(Note, u64)> {
        self.notes.get(&id).copied()
    }

    /// 有幾個鬧鐘沒有響。
    #[must_use]
    pub fn missed_count(&self) -> usize {
        self.notes.values().filter(|n| n.0.is_miss()).count()
    }

    /// 最近一個沒有響的鬧鐘（`now` 之前 12 小時內）。
    #[must_use]
    pub fn recent_miss(&self, now: u64) -> Option<u32> {
        self.notes
            .iter()
            .filter(|(_, (note, at))| note.is_miss() && now.saturating_sub(*at) < DAY_MS / 2)
            .max_by_key(|(_, (_, at))| *at)
            .map(|(id, _)| *id)
    }

    /// 稍後會再響的時間。
    #[must_use]
    pub fn snoozed_until(&self, id: u32) -> Option<u64> {
        self.plan
            .iter()
            .find(|r| r.snoozed && r.alarms.contains(&id))
            .map(|r| r.at)
    }

    /// 這個鬧鐘下一次響的時間；關閉時為 `None`。
    #[must_use]
    pub fn next_ring(&self, alarm: &Alarm, now: u64, zone: Zone) -> Option<u64> {
        if !alarm.on {
            return None;
        }
        let regular = self.upcoming(alarm, now, zone).next();
        self.snoozed_until(alarm.id)
            .filter(|at| *at > now)
            .into_iter()
            .chain(regular)
            .min()
    }

    /// 最快會響的鬧鐘與時間。
    #[must_use]
    pub fn next(&self, now: u64, zone: Zone) -> Option<(&Alarm, u64)> {
        self.alarms
            .iter()
            .filter_map(|a| Some((a, self.next_ring(a, now, zone)?)))
            .min_by_key(|(_, at)| *at)
    }

    /// 接下來各次響鈴，由近到遠。
    #[must_use]
    pub fn coming(&self, now: u64, zone: Zone, count: usize) -> Vec<(u64, &Alarm)> {
        let mut all: Vec<(u64, &Alarm)> = self
            .alarms
            .iter()
            .filter(|a| a.on)
            .flat_map(|a| self.upcoming(a, now, zone).map(move |at| (at, a)))
            .collect();
        all.sort_by_key(|(at, a)| (*at, a.id));
        all.truncate(count);
        all
    }

    /// 接下來 8 天內依星期會響的時間（不含稍後提醒）；只響一次的最多一個。
    fn upcoming(&self, alarm: &Alarm, now: u64, zone: Zone) -> impl Iterator<Item = u64> + use<> {
        let today = zone.local(now).epoch_day;
        let not_before = self
            .rang
            .get(&alarm.id)
            .map_or(now, |at| now.max(at + REPEAT_GUARD_MS));
        let (days, hour, minute) = (alarm.days, alarm.hour, alarm.minute);
        let limit = if days == 0 { 1 } else { usize::MAX };
        (today..=today + 8)
            .filter(move |day| {
                days == 0 || days & (1 << deskkit_sdk::time::weekday_from_days(*day)) != 0
            })
            .map(move |day| zone.at(day, hour, minute))
            .filter(move |at| *at > not_before)
            .take(limit)
    }

    fn sort(&mut self) {
        self.alarms.sort_by_key(|a| (a.hour, a.minute, a.id));
    }

    /// 新增一個開啟的鬧鐘；已滿時回傳 `None`。
    pub fn add(&mut self, hour: u8, minute: u8, label: &str) -> Option<u32> {
        if self.alarms.len() >= MAX_ALARMS {
            return None;
        }
        self.last_id += 1;
        self.alarms.push(Alarm {
            id: self.last_id,
            hour,
            minute,
            days: 0,
            on: true,
            label: clean_label(label),
        });
        self.sort();
        Some(self.last_id)
    }

    /// 修改一個鬧鐘並清掉它的標示；改了時間就不再受「剛響過」限制，稍後提醒也取消。
    pub fn edit(&mut self, id: u32, change: impl FnOnce(&mut Alarm)) {
        let Some(alarm) = self.alarms.iter_mut().find(|a| a.id == id) else {
            return;
        };
        let before = (alarm.hour, alarm.minute);
        change(alarm);
        let moved = before != (alarm.hour, alarm.minute);
        if moved || !alarm.on {
            for ring in &mut self.plan {
                ring.alarms.retain(|a| *a != id);
            }
        }
        if moved {
            self.rang.remove(&id);
        }
        self.notes.remove(&id);
        self.sort();
    }

    /// 刪除一個鬧鐘。
    pub fn remove(&mut self, id: u32) {
        self.alarms.retain(|a| a.id != id);
        self.notes.remove(&id);
        self.rang.remove(&id);
        for ring in self.plan.iter_mut().chain(&mut self.ringing) {
            ring.alarms.retain(|a| *a != id);
        }
    }

    /// 全部關閉；回傳是否有變動。
    pub fn disable_all(&mut self) -> bool {
        let ids: Vec<u32> = self.alarms.iter().filter(|a| a.on).map(|a| a.id).collect();
        for id in &ids {
            self.edit(*id, |a| a.on = false);
        }
        !ids.is_empty()
    }

    /// 清掉一個鬧鐘的標示。
    pub fn clear_note(&mut self, id: u32) {
        self.notes.remove(&id);
    }

    /// 卡片上按了「關閉」或「稍後」：取出正在響的全部；要取消宿主通知的 id 由呼叫端處理。
    pub fn take_ringing(&mut self) -> Vec<Ring> {
        std::mem::take(&mut self.ringing)
    }

    /// 正在響、但鬧鐘都已刪除的：取出讓呼叫端停止鈴聲。
    pub fn take_orphans(&mut self) -> Vec<Ring> {
        let (gone, kept) = std::mem::take(&mut self.ringing)
            .into_iter()
            .partition(|r| r.alarms.is_empty());
        self.ringing = kept;
        gone
    }

    /// 稍後再響：用新的 id，宿主對舊 id 回報的「已關閉」不會影響它。
    pub fn snooze(&mut self, ring: Ring, now: u64, minutes: u64) {
        self.plan.push(Ring {
            id: format!("{}s", ring.id),
            at: now + minutes * MINUTE_MS,
            snoozed: true,
            ..ring
        });
    }

    /// 這一次響完了：只響一次的自動關閉。
    pub fn finish(&mut self, ring: &Ring) {
        for alarm in &mut self.alarms {
            if ring.alarms.contains(&alarm.id) && alarm.days == 0 {
                alarm.on = false;
            }
        }
    }

    fn finish_with(&mut self, ring: &Ring, note: Note) {
        self.finish(ring);
        for id in &ring.alarms {
            self.notes.insert(*id, (note, ring.base));
        }
    }

    /// 套用宿主回報的結果；回傳是否有新的。
    pub fn apply(&mut self, events: &[NotifyEvent]) -> bool {
        let mut news = false;
        for event in events {
            if event.seq <= self.seq {
                continue;
            }
            self.seq = event.seq;
            news = true;
            let take = |list: &mut Vec<Ring>| {
                let at = list.iter().position(|r| r.id == event.id)?;
                Some(list.remove(at))
            };
            let Some(mut ring) = take(&mut self.ringing).or_else(|| take(&mut self.plan)) else {
                continue;
            };
            match event.outcome {
                NotifyOutcome::Fired | NotifyOutcome::Late => {
                    for id in &ring.alarms {
                        self.notes.remove(id);
                        self.rang.insert(*id, ring.base);
                    }
                    self.ringing.push(ring);
                }
                NotifyOutcome::Snoozed => {
                    ring.at = event.at_ms;
                    ring.snoozed = true;
                    self.plan.push(ring);
                }
                NotifyOutcome::Dismissed => self.finish(&ring),
                NotifyOutcome::Unanswered => self.finish_with(&ring, Note::Unanswered),
                NotifyOutcome::Dropped => self.finish_with(&ring, Note::Missed),
                NotifyOutcome::InGame => self.finish_with(&ring, Note::InGame),
            }
        }
        news
    }

    /// 宿主一直沒有回報的：該響而沒有消息的標成沒有響，響太久的收掉。回傳是否有變動。
    pub fn settle(&mut self, now: u64) -> bool {
        let (silent, plan): (Vec<Ring>, Vec<Ring>) = std::mem::take(&mut self.plan)
            .into_iter()
            .partition(|r| r.at + SILENT_MISS_MS < now);
        self.plan = plan;
        let (stuck, ringing): (Vec<Ring>, Vec<Ring>) = std::mem::take(&mut self.ringing)
            .into_iter()
            .partition(|r| r.at + 2 * SILENT_MISS_MS < now);
        self.ringing = ringing;
        for ring in &silent {
            self.finish_with(ring, Note::Missed);
        }
        for ring in &stuck {
            self.finish_with(ring, Note::Unanswered);
        }
        !(silent.is_empty() && stuck.is_empty())
    }

    /// 兩次喚醒（每分鐘一次）之間隔了很久，中間該響的沒有響：電腦當時在睡眠。回傳是否有變動。
    ///
    /// 剛啟動時（`before` 為 0）分不出是關機還是 `DeskKit` 沒有執行，維持「沒有響」。
    pub fn explain_misses(&mut self, before: u64, now: u64) -> bool {
        let slept =
            |at: u64| before > 0 && before < at && at + u64::from(EXPIRES_SECS) * 1_000 <= now;
        let mut changed = false;
        for (note, at) in self.notes.values_mut() {
            if *note == Note::Missed && slept(*at) {
                *note = Note::Asleep;
                changed = true;
            }
        }
        changed
    }

    /// 重新排好最近的幾次響鈴；同一分鐘的合成一次。
    pub fn replan(&mut self, now: u64, zone: Zone) -> PlanChange {
        let old = std::mem::take(&mut self.plan);
        let is_on = |id: &u32| self.alarms.iter().any(|a| a.id == *id && a.on);
        let (mut wanted, rest): (Vec<Ring>, Vec<Ring>) = old
            .iter()
            .cloned()
            .map(|mut r| {
                r.alarms.retain(&is_on);
                r
            })
            // 稍後提醒，以及時間已到、還在等宿主回報的
            .partition(|r| !r.alarms.is_empty() && (r.snoozed || r.at <= now));
        drop(rest);
        let mut busy: Vec<u32> = wanted.iter().flat_map(|r| r.alarms.clone()).collect();
        busy.extend(self.ringing.iter().flat_map(|r| r.alarms.clone()));
        for (at, alarm) in self.coming(now, zone, PLAN_LEN * MAX_ALARMS) {
            // 只響一次的正在響或稍後中：沒有下一次
            if alarm.days == 0 && busy.contains(&alarm.id) {
                continue;
            }
            if let Some(ring) = wanted.iter_mut().find(|r| !r.snoozed && r.at == at) {
                ring.alarms.push(alarm.id);
            } else if wanted.len() < PLAN_LEN {
                let day = zone.local(at).epoch_day;
                let minute = u16::from(alarm.hour) * 60 + u16::from(alarm.minute);
                wanted.push(Ring {
                    id: format!("a{}-{day}-{minute}", alarm.id),
                    at,
                    base: at,
                    snoozed: false,
                    alarms: vec![alarm.id],
                });
            }
        }
        let change = PlanChange {
            cancel: old
                .into_iter()
                .filter(|r| wanted.iter().all(|w| w.id != r.id))
                .map(|r| r.id)
                .collect(),
            schedule: wanted.iter().filter(|r| r.at > now).cloned().collect(),
        };
        self.plan = wanted;
        change
    }

    /// 這次響鈴的標籤（合併時以頓號連接）。
    #[must_use]
    pub fn labels(&self, ring: &Ring) -> String {
        let labels: Vec<&str> = ring
            .alarms
            .iter()
            .filter_map(|id| self.get(*id))
            .map(|a| a.label.as_str())
            .filter(|l| !l.is_empty())
            .collect();
        labels.join("、")
    }

    /// 通知內容。
    #[must_use]
    pub fn notification(&self, ring: &Ring, time: &str) -> Notification {
        let labels = self.labels(ring);
        Notification {
            title: format!("鬧鐘 {time}"),
            body: if labels.is_empty() {
                "時間到了".to_string()
            } else {
                labels
            },
            urgency: Urgency::TimeSensitive,
            on_click: ClickAction::RevealWidget,
            expires_after_secs: Some(EXPIRES_SECS),
        }
    }

    /// 本週每一天會響幾個（只響一次的算在它會響的那天）。
    #[must_use]
    pub fn week_counts(&self, now: u64, zone: Zone) -> [usize; 7] {
        let today = zone.local(now);
        let monday = today.epoch_day - i64::from(today.weekday);
        std::array::from_fn(|i| {
            let on_day = |a: &&Alarm| {
                if a.days != 0 {
                    return a.days & (1 << i) != 0;
                }
                let day = self
                    .next_ring(a, now, zone)
                    .map(|at| zone.local(at).epoch_day - monday);
                day.and_then(|d| usize::try_from(d).ok()) == Some(i)
            };
            self.alarms.iter().filter(|a| a.on).filter(on_day).count()
        })
    }

    /// 示意畫面：讓一個鬧鐘看起來正在響、稍後中、沒有響或沒有回應。
    pub fn stage(&mut self, scene: &str, id: u32, now: u64, zone: Zone) {
        let ring = Ring {
            id: format!("demo{id}"),
            at: now,
            base: now,
            snoozed: false,
            alarms: vec![id],
        };
        // 今天原本該響的時間
        let today = zone.local(now).epoch_day;
        let due = self
            .get(id)
            .map_or(now, |a| zone.at(today, a.hour, a.minute));
        match scene {
            "ring" => self.ringing.push(ring),
            "snooze" => self.snooze(ring, now, 10),
            "asleep" => drop(self.notes.insert(id, (Note::Asleep, due))),
            "missed" => drop(self.notes.insert(id, (Note::Missed, due))),
            "game" => drop(self.notes.insert(id, (Note::InGame, due))),
            "unanswered" => {
                self.notes.insert(id, (Note::Unanswered, due));
            }
            _ => {}
        }
    }
}
