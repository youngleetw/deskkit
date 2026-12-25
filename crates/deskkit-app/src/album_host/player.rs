//! 一張相簿卡片的播放狀態：目前的照片、下一次換片的時間、暫停與換片動畫。
//!
//! 不碰視窗、不碰檔案：輸入設定、格子大小與時間，輸出要交給背景執行緒的工作與要顯示的內容。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskkit_render::photo::{PhotoCell, PhotoImage, PhotoMotion, PhotoSet, PhotoTransition};
use deskkit_render::photo_exif::PhotoDate;

use super::order::{Order, Sequence};
use super::scan::{Listing, ScanError, Source};
use super::worker::{Done, Job, Pick, Shot, Want};

/// 手動換片的動畫長度。
const MANUAL_SLIDE: Duration = Duration::from_millis(250);
/// 減少動態效果時的淡入長度。
const REDUCED_FADE: Duration = Duration::from_millis(200);
/// 晚了這麼久才輪到換片（剛解鎖、剛離開全螢幕）：直接換，不播放動畫。
const OVERDUE_MS: u64 = 2_000;
/// 讀取超過這麼久時改說「資料夾很大」。
const SLOW_SCAN: Duration = Duration::from_secs(10);
/// 換片很頻繁時，播放位置最多隔這麼久才寫進設定檔一次。
const SAVE_EVERY_MS: u64 = 5 * 60_000;

/// 找不到資料夾後多久再試：每次加倍，最長 15 分鐘。
const RETRY_FIRST: Duration = Duration::from_secs(30);
const RETRY_MAX: Duration = Duration::from_secs(15 * 60);
/// 逾時之後最多為了重試醒來幾次（約半小時）；之後只在桌面因為別的事醒來時順便試。
const RETRY_WAKES: u32 = 6;

/// 多久換一張。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interval {
    Millis(u64),
    /// 每天午夜（本機時間）
    Daily,
    Manual,
}

impl Interval {
    fn from_config(value: &str) -> Self {
        Self::Millis(match value {
            "10s" => 10_000,
            "30s" => 30_000,
            "1m" => 60_000,
            "15m" => 15 * 60_000,
            "1h" => 60 * 60_000,
            "1d" => return Self::Daily,
            "manual" => return Self::Manual,
            _ => 5 * 60_000,
        })
    }

    /// 從 `from_ms`（UNIX）起的下一次換片時間。
    fn after(self, from_ms: u64, offset_minutes: i32) -> Option<u64> {
        const DAY_MS: i64 = 86_400_000;
        match self {
            Self::Millis(ms) => Some(from_ms.saturating_add(ms)),
            Self::Daily => {
                let offset = i64::from(offset_minutes) * 60_000;
                let local = i64::try_from(from_ms).ok()? + offset;
                u64::try_from((local.div_euclid(DAY_MS) + 1) * DAY_MS - offset).ok()
            }
            Self::Manual => None,
        }
    }
}

/// 會影響播放的設定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub source: Source,
    pub interval: Interval,
    pub transition: PhotoTransition,
}

impl Settings {
    pub fn read(values: &BTreeMap<String, String>) -> Self {
        let text = |key: &str| values.get(key).map_or("", |v| v.trim());
        Self {
            source: Source {
                folder: PathBuf::from(text("folder")),
                order: Order::from_config(values.get("order")),
                subfolders: matches!(text("subfolders"), "true" | "1"),
            },
            interval: Interval::from_config(text("interval")),
            transition: PhotoTransition::from_config(text("transition")),
        }
    }
}

/// 存進設定檔的播放位置：`v1;種子;下一個位置;暫停;上次換片時間`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub seed: u64,
    /// 下一張的位置
    pub next: i64,
    pub paused: bool,
    pub last_ms: u64,
}

impl Cursor {
    pub fn parse(value: &str) -> Option<Self> {
        let mut parts = value.trim().split(';');
        if parts.next()? != "v1" {
            return None;
        }
        Some(Self {
            seed: parts.next()?.parse().ok()?,
            next: parts
                .next()?
                .parse()
                .ok()
                .filter(|n: &i64| n.unsigned_abs() < 1 << 48)?,
            paused: parts.next()? == "1",
            last_ms: parts.next()?.parse().ok()?,
        })
    }

    pub fn to_wire(self) -> String {
        format!(
            "v1;{};{};{};{}",
            self.seed,
            self.next,
            u8::from(self.paused),
            self.last_ms
        )
    }
}

/// 沒有照片可以顯示的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trouble {
    Missing,
    Denied,
    Unreadable,
    /// 照片都只在雲端
    Cloud,
}

/// 目前的時間。
#[derive(Debug, Clone, Copy)]
pub struct Now {
    pub at: Instant,
    pub unix_ms: u64,
    pub offset_minutes: i32,
}

/// 系統的動態效果設定。
#[derive(Debug, Clone, Copy, Default)]
pub struct MotionPrefs {
    /// 減少動態效果
    pub reduced: bool,
    /// 省電模式或遠端連線：不播放動畫
    pub plain: bool,
}

/// 進行中的換片動畫。
#[derive(Debug, Clone)]
struct Motion {
    previous: Arc<PhotoImage>,
    kind: PhotoTransition,
    forward: bool,
    started: Instant,
    length: Duration,
}

impl Motion {
    fn time(&self, now: Instant) -> f32 {
        let past = now.saturating_duration_since(self.started).as_secs_f32();
        (past / self.length.as_secs_f32().max(0.001)).min(1.0)
    }
}

/// 一格目前顯示的照片。
#[derive(Debug, Clone)]
struct Frame {
    pos: i64,
    index: usize,
    image: Arc<PhotoImage>,
    date: Option<PhotoDate>,
    previous_date: Option<PhotoDate>,
    motion: Option<Motion>,
}

/// 送出去、還沒回來的工作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    Scan {
        since: Instant,
    },
    /// 第一次顯示、換尺寸或換了清單
    Fill,
    /// 自動換一格
    Auto {
        late: bool,
    },
    /// 手動換一整組
    Manual {
        forward: bool,
    },
}

/// 一張相簿卡片。
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // 彼此獨立的旗標
pub struct Player {
    settings: Settings,
    cursor: Cursor,
    listing: Option<Arc<Listing>>,
    sequence: Sequence,
    /// 讀不出來的照片
    bad: Vec<bool>,
    trouble: Option<Trouble>,
    /// 連續找不到資料夾的次數與下一次重試的時間
    misses: u32,
    retry_at: Option<Instant>,
    /// 這一輪找不到是因為讀取逾時（例如外接硬碟還在啟動）
    timed_out: bool,
    /// 逾時的工作與當時的清單：結果晚到時還能用
    stalled: Option<(Pending, Option<Arc<Listing>>)>,
    /// 最近一份清單的照片數：重新讀取時版面維持不變
    known: usize,
    /// 每一格的像素大小
    cells: Vec<(u32, u32)>,
    frames: Vec<Option<Frame>>,
    /// 目前的照片是以哪些大小解碼的；空的表示需要重新解碼
    decoded_for: Vec<(u32, u32)>,
    /// 畫面上的照片來自舊的清單：位置不能沿用
    stale: bool,
    /// GPU 裝置重建過：畫面上的照片已經沒有像素，等著重新解碼
    lost: bool,
    /// 下一個要換的格子
    turn: usize,
    due_ms: Option<u64>,
    pending: Option<Pending>,
    ticket: u64,
    /// 等著執行的手動換片（工作進行中按下時先記著）
    queued: Option<bool>,
    save: bool,
    last_save_ms: u64,
}

impl Player {
    pub fn new(settings: Settings, cursor: Option<Cursor>, now: Now) -> Self {
        // 新的隨機順序先存起來，下次啟動才接得上
        let is_new = cursor.is_none();
        let cursor = cursor.unwrap_or(Cursor {
            seed: now.unix_ms ^ 0x5DEE_CE66,
            next: 0,
            paused: false,
            last_ms: now.unix_ms,
        });
        Self {
            settings,
            cursor,
            listing: None,
            sequence: Sequence::default(),
            bad: Vec::new(),
            trouble: None,
            misses: 0,
            retry_at: None,
            timed_out: false,
            stalled: None,
            known: 0,
            cells: Vec::new(),
            frames: Vec::new(),
            decoded_for: Vec::new(),
            stale: false,
            lost: false,
            turn: 0,
            due_ms: None,
            pending: None,
            ticket: 0,
            queued: None,
            save: is_new,
            last_save_ms: now.unix_ms,
        }
    }

    pub const fn cursor(&self) -> Cursor {
        self.cursor
    }

    /// 掃描結果（設定頁用）：略過的檔案數與是否超過上限；還沒讀完時為 `None`。
    pub fn scan_note(&self) -> Option<String> {
        let listing = self.listing.as_ref()?;
        let skipped = listing.skipped + self.bad_count();
        Some(format!(
            "{skipped};{};{}",
            u8::from(listing.limited),
            listing.cloud
        ))
    }

    fn bad_count(&self) -> usize {
        self.bad.iter().filter(|b| **b).count()
    }

    /// 套用設定；資料夾、順序或子資料夾改變時重新讀取。
    pub fn set_settings(&mut self, settings: Settings, now: Now) {
        if settings == self.settings {
            return;
        }
        let folder_changed = settings.source.folder != self.settings.source.folder;
        let source_changed = settings.source != self.settings.source;
        let interval_changed = settings.interval != self.settings.interval;
        self.settings = settings;
        if source_changed {
            self.rescan();
            self.cursor.next = 0;
            self.save = true;
        }
        if folder_changed {
            // 換了資料夾：舊照片不留在畫面上
            self.frames.clear();
            self.cursor.seed = self.cursor.seed.rotate_left(17) ^ now.unix_ms;
            self.cursor.last_ms = now.unix_ms;
        }
        if interval_changed {
            self.restart_interval(now);
        }
    }

    /// 重新讀取資料夾；畫面上的照片留到新的好了才換。
    pub fn rescan(&mut self) {
        self.listing = None;
        self.trouble = None;
        self.pending = None;
        self.queued = None;
        self.found();
        // 進行中的工作作廢
        self.ticket += 1;
    }

    /// 每一格的像素大小；`card` 為整張卡片，只有一張照片時使用。
    pub fn set_cells(&mut self, cells: &[(u32, u32)], card: (u32, u32)) {
        if self.only_one() {
            self.cells = vec![card];
        } else if !cells.is_empty() && self.cells != cells {
            self.cells = cells.to_vec();
        }
    }

    /// 可以播放的照片數。
    fn total(&self) -> usize {
        self.listing
            .as_ref()
            .map_or(0, |l| l.files.len())
            .saturating_sub(self.bad_count())
    }

    /// 資料夾裡有照片，但全部只在雲端。
    fn only_cloud(&self) -> bool {
        self.listing
            .as_ref()
            .is_some_and(|l| l.files.is_empty() && l.cloud > 0)
    }

    pub fn folder(&self) -> &Path {
        &self.settings.source.folder
    }

    /// 進行中的工作太久沒有結果：當作讀不到，畫面上的照片留著。
    pub fn time_out(&mut self, now: Now) {
        self.stalled = self.pending.take().map(|p| (p, self.listing.take()));
        self.timed_out = true;
        self.missing(now);
        if self.stalled.is_none() {
            // 等待中按過重新整理（或改了設定）：卡住的讀取一結束就再試
            self.retry_at = Some(now.at);
        }
    }

    /// 逾時的工作終於有了結果：讀得到就直接用；讀不到就等下一次重試。
    pub fn finish_late(&mut self, ticket: u64, done: Done, prefs: MotionPrefs, now: Now) {
        if ticket != self.ticket || matches!(done, Done::Listed(Err(_))) {
            return;
        }
        let Some((pending, listing)) = self.stalled.take() else {
            return;
        };
        self.found();
        self.trouble = None;
        self.pending = Some(pending);
        self.listing = listing;
        self.finish(ticket, done, prefs, now);
    }

    /// 上一項讀取還卡著時按了重新整理：它一結束就重新讀取。
    pub fn retry_soon(&mut self, now: Now) {
        self.stalled = None;
        self.misses = 0;
        self.retry_at = Some(now.at);
    }

    /// GPU 裝置重建了：照片只存在舊的裝置上，以同樣的位置重新解碼。
    pub fn gpu_lost(&mut self) {
        if !self.has_photos() {
            return;
        }
        if self.trouble.is_some() {
            // 資料夾不在，沒有東西可以重新解碼：改為顯示原因
            self.frames.clear();
            return;
        }
        for frame in self.frames.iter_mut().flatten() {
            frame.motion = None;
        }
        self.decoded_for.clear();
        self.lost = true;
    }

    fn missing(&mut self, now: Now) {
        if std::mem::take(&mut self.lost) {
            self.frames.clear();
        }
        self.listing = None;
        self.bad.clear();
        self.trouble = Some(Trouble::Missing);
        let wait = RETRY_FIRST * (1 << self.misses.min(5));
        self.misses = self.misses.saturating_add(1);
        self.retry_at = Some(now.at + wait.min(RETRY_MAX));
        self.restart_interval(now);
    }

    /// 不再是「找不到資料夾」：重試從頭算起。
    fn found(&mut self) {
        self.misses = 0;
        self.retry_at = None;
        self.timed_out = false;
        self.stalled = None;
    }

    fn only_one(&self) -> bool {
        self.listing.is_some() && self.total() == 1
    }

    pub fn has_photos(&self) -> bool {
        self.frames.iter().any(Option::is_some)
    }

    /// 暫停或繼續。
    pub fn toggle(&mut self, now: Now) {
        self.cursor.paused = !self.cursor.paused;
        self.restart_interval(now);
        self.save = true;
    }

    /// 上一張或下一張（整組）。
    pub fn skip(&mut self, forward: bool) {
        if self.has_photos() && self.total() > 1 {
            self.queued = Some(forward);
        }
    }

    fn restart_interval(&mut self, now: Now) {
        self.schedule_from(now.unix_ms, now);
    }

    fn schedule_from(&mut self, from_ms: u64, now: Now) {
        self.due_ms = (!self.cursor.paused)
            .then(|| self.settings.interval.after(from_ms, now.offset_minutes))
            .flatten();
    }

    /// 清掉已經播完的換片動畫；回傳是否還在動。
    pub fn settle(&mut self, now: Instant) -> bool {
        let mut moving = false;
        for frame in self.frames.iter_mut().flatten() {
            if frame.motion.as_ref().is_some_and(|m| m.time(now) >= 1.0) {
                frame.motion = None;
            }
            moving |= frame.motion.is_some();
        }
        moving
    }

    /// 要交給背景執行緒的下一項工作；沒有事做時為 `None`。
    pub fn next_job(&mut self, key: &str, now: Now) -> Option<Job> {
        if self.pending.is_some() || self.settings.source.folder.as_os_str().is_empty() {
            return None;
        }
        if self.listing.is_none() {
            if self.trouble.is_some() && !self.retry_missing(now) {
                return None;
            }
            self.pending = Some(Pending::Scan { since: now.at });
            self.stalled = None;
            self.ticket += 1;
            return Some(Job::Scan {
                key: key.to_string(),
                ticket: self.ticket,
                source: self.settings.source.clone(),
            });
        }
        if self.cells.is_empty() || self.total() == 0 {
            return None;
        }
        if self.decoded_for != self.cells {
            // 第一次、換了尺寸或版面：同樣的照片重新解碼
            let shown: Vec<i64> = self.frames.iter().flatten().map(|f| f.pos).collect();
            let pick = if !self.stale && shown.len() == self.cells.len() {
                Pick::At(shown)
            } else {
                let count = i64::try_from(self.cells.len()).unwrap_or(1);
                let started = self.cursor.next != 0;
                Pick::Walk {
                    pos: if started { self.cursor.next - count } else { 0 },
                    step: 1,
                }
            };
            return Some(self.decode(key, Pending::Fill, pick, self.all_cells(), now));
        }
        if let Some(forward) = self.queued.take() {
            let pos = if forward {
                self.cursor.next
            } else {
                let first = self.frames.iter().flatten().map(|f| f.pos).min();
                first.unwrap_or(self.cursor.next) - 1
            };
            let step = if forward { 1 } else { -1 };
            let pick = Pick::Walk { pos, step };
            return Some(self.decode(
                key,
                Pending::Manual { forward },
                pick,
                self.all_cells(),
                now,
            ));
        }
        let due = self.due_ms.filter(|_| self.total() > 1)?;
        if now.unix_ms < due {
            return None;
        }
        let late = now.unix_ms - due > OVERDUE_MS;
        let cell = self.turn % self.cells.len();
        let size = self.cells.get(cell).copied()?;
        let pick = Pick::Walk {
            pos: self.cursor.next,
            step: 1,
        };
        let wants = vec![Want { cell, size }];
        Some(self.decode(key, Pending::Auto { late }, pick, wants, now))
    }

    /// 資料夾不見了：間隔越來越長地再找。畫面上還有照片時每次該換片也找一次；逾時過的除外，
    /// 沒有回應的磁碟不值得每次換片都等。
    fn retry_missing(&mut self, now: Now) -> bool {
        let due = !self.timed_out
            && self.has_photos()
            && self.due_ms.is_some_and(|due| now.unix_ms >= due);
        if due {
            self.restart_interval(now);
        }
        let again = self.trouble == Some(Trouble::Missing)
            && self.retry_at.is_some_and(|retry| now.at >= retry);
        due || again
    }

    fn all_cells(&self) -> Vec<Want> {
        self.cells
            .iter()
            .enumerate()
            .map(|(cell, size)| Want { cell, size: *size })
            .collect()
    }

    fn decode(
        &mut self,
        key: &str,
        pending: Pending,
        pick: Pick,
        wants: Vec<Want>,
        now: Now,
    ) -> Job {
        self.pending = Some(pending);
        self.ticket += 1;
        Job::Decode {
            key: key.to_string(),
            ticket: self.ticket,
            listing: self.listing.clone().unwrap_or_default(),
            sequence: self.sequence.clone(),
            // 剛讀完清單或只是換尺寸時不必再看一次資料夾
            check: (pending != Pending::Fill || self.lost).then(|| self.settings.source.clone()),
            pick,
            wants,
            bad: self.bad.clone(),
            offset_minutes: now.offset_minutes,
        }
    }

    /// 背景工作完成；過期的結果忽略。
    pub fn finish(&mut self, ticket: u64, done: Done, prefs: MotionPrefs, now: Now) {
        if ticket != self.ticket {
            return;
        }
        let Some(pending) = self.pending.take() else {
            return;
        };
        match done {
            Done::Listed(Ok(listing)) => {
                self.found();
                let count = listing.files.len();
                self.known = count;
                self.bad = vec![false; count];
                self.sequence = Sequence::new(self.settings.source.order, self.cursor.seed, count);
                self.listing = Some(Arc::new(listing));
                self.trouble = None;
                self.stale = true;
                match pending {
                    // 換片前發現資料夾變了：用新清單接著換，畫面上的照片照常轉場
                    Pending::Manual { forward } => self.queued = Some(forward),
                    Pending::Auto { .. } => {}
                    _ => self.decoded_for.clear(),
                }
                if count == 0 {
                    self.frames.clear();
                    self.decoded_for.clear();
                }
            }
            Done::Listed(Err(ScanError::Missing)) => self.missing(now),
            Done::Listed(Err(ScanError::Denied)) => {
                self.found();
                self.listing = None;
                self.bad.clear();
                self.trouble = Some(Trouble::Denied);
                self.frames.clear();
                self.restart_interval(now);
            }
            Done::Decoded { shots, bad, cloud } => {
                self.bad = bad;
                self.show(pending, shots, prefs, now);
                if cloud && self.trouble == Some(Trouble::Unreadable) {
                    self.trouble = Some(Trouble::Cloud);
                }
            }
        }
    }

    fn show(&mut self, pending: Pending, shots: Vec<Shot>, prefs: MotionPrefs, now: Now) {
        let was_lost = self.lost;
        if pending == Pending::Fill {
            if was_lost && shots.is_empty() && self.total() > 0 {
                // 暫時讀不到（例如隨身碟剛被拔掉）：稍後重新讀取資料夾
                self.missing(now);
                return;
            }
            self.decoded_for.clone_from(&self.cells);
            if std::mem::take(&mut self.lost) {
                // 沒有重新解碼成功的不留下空的位置
                for (cell, frame) in self.frames.iter_mut().enumerate() {
                    if !shots.iter().any(|s| s.cell == cell) {
                        *frame = None;
                    }
                }
            }
        }
        self.known = self.total();
        let Some(last) = shots.iter().map(|s| s.pos).max() else {
            // 一張都讀不出來（包括全部打不開）
            if self.total() == 0 || !self.has_photos() {
                self.trouble = Some(Trouble::Unreadable);
                self.frames.clear();
            }
            self.restart_interval(now);
            return;
        };
        self.trouble = None;
        let first = !self.has_photos();
        let (kind, length, forward) = self.motion_for(pending, prefs);
        self.frames.resize(self.cells.len(), None);
        for shot in shots {
            let Some(slot) = self.frames.get_mut(shot.cell) else {
                continue;
            };
            let before = slot.take();
            let previous_date = before.as_ref().and_then(|b| b.date);
            let motion = before
                .filter(|_| !length.is_zero() && !was_lost)
                .map(|b| Motion {
                    previous: b.image,
                    kind,
                    forward,
                    started: now.at,
                    length,
                });
            *slot = Some(Frame {
                pos: shot.pos,
                index: shot.index,
                image: shot.image,
                date: shot.date,
                previous_date,
                motion,
            });
        }
        if pending == Pending::Fill {
            if self.stale || first {
                self.cursor.next = last + 1;
                self.turn = 0;
            }
            self.stale = false;
            if first || self.due_ms.is_none() {
                // 重新啟動後從上次換片的時間接著算
                self.schedule_from(self.cursor.last_ms.min(now.unix_ms), now);
            }
            return;
        }
        let manual = matches!(pending, Pending::Manual { .. });
        self.cursor.next = last + 1;
        self.turn = if manual {
            0
        } else {
            (self.turn + 1) % self.cells.len().max(1)
        };
        // 舊清單的照片都換掉之前，換尺寸時不能沿用位置；整組換過就沒問題
        self.stale &= !(manual || self.cells.len() == 1);
        self.cursor.last_ms = now.unix_ms;
        self.restart_interval(now);
        let seldom = !matches!(self.settings.interval, Interval::Millis(ms) if ms < SAVE_EVERY_MS);
        let aged = now.unix_ms.saturating_sub(self.last_save_ms) >= SAVE_EVERY_MS;
        self.save |= manual || seldom || aged;
    }

    /// 這次換片的 (效果, 長度, 是否往後)。
    fn motion_for(
        &self,
        pending: Pending,
        prefs: MotionPrefs,
    ) -> (PhotoTransition, Duration, bool) {
        let chosen = self.settings.transition;
        let forward = pending != Pending::Manual { forward: false };
        let manual = matches!(pending, Pending::Manual { .. });
        let still = pending == Pending::Fill || pending == Pending::Auto { late: true };
        if prefs.plain || chosen == PhotoTransition::None || still {
            (PhotoTransition::None, Duration::ZERO, forward)
        } else if prefs.reduced {
            (PhotoTransition::Fade, REDUCED_FADE, forward)
        } else if manual {
            (PhotoTransition::Slide, MANUAL_SLIDE, forward)
        } else {
            (chosen, chosen.duration(), forward)
        }
    }

    /// 播放位置是否該寫進設定檔；取走後不再重複。
    pub fn take_save(&mut self, now: Now) -> bool {
        // 有照片之後才有值得存的位置
        let save = self.save && self.has_photos();
        if save {
            self.save = false;
            self.last_save_ms = now.unix_ms;
        }
        save
    }

    /// 傳給小工具的狀態。
    pub fn state_line(&self, now: Instant) -> String {
        let shown = self.has_photos();
        let phase = match self.trouble {
            _ if self.settings.source.folder.as_os_str().is_empty() => "none",
            Some(Trouble::Missing) => "missing",
            Some(Trouble::Denied) => "denied",
            Some(Trouble::Unreadable) => "unreadable",
            Some(Trouble::Cloud) => "cloud",
            None if self.only_cloud() => "cloud",
            None if self.listing.is_some() && self.total() == 0 => "empty",
            None if shown => "ok",
            None => match self.pending {
                Some(Pending::Scan { since }) if now >= since + SLOW_SCAN => "scanning_long",
                _ => "scanning",
            },
        };
        let main = self.frames.first().and_then(Option::as_ref);
        // 日期和照片一起在換到一半時換
        let date = main
            .and_then(|f| match &f.motion {
                Some(m) if m.time(now) < 0.5 => f.previous_date,
                _ => f.date,
            })
            .map_or_else(String::new, |(y, m, d)| format!("{y:04}-{m:02}-{d:02}"));
        let index = main.map_or(0, |f| f.index + 1);
        // 重新讀取或資料夾不見時沒有清單：沿用上一次的張數，版面才不會跳動
        let total = match self.total() {
            0 if shown && self.listing.is_none() => self.known,
            total => total,
        };
        let paused = u8::from(self.cursor.paused);
        format!(
            "v1;{phase};{index};{total};{paused};{date};{}",
            self.bad_count()
        )
    }

    /// 目前要畫的照片；沒有照片時為 `None`。
    pub fn photos(&self, now: Instant) -> Option<Arc<PhotoSet>> {
        let cell = |frame: &Option<Frame>| {
            frame
                .as_ref()
                .map_or_else(PhotoCell::default, |f| PhotoCell {
                    current: Some(Arc::clone(&f.image)),
                    motion: f.motion.as_ref().map(|m| PhotoMotion {
                        previous: Arc::clone(&m.previous),
                        kind: m.kind,
                        time: m.time(now),
                        forward: m.forward,
                    }),
                })
        };
        self.has_photos().then(|| {
            Arc::new(PhotoSet {
                cells: self.frames.iter().map(cell).collect(),
            })
        })
    }

    /// 下一次需要醒來的時間；其他工作由結果叫醒。
    pub fn next_due(&self, now: Now) -> Option<Instant> {
        if let Some(pending) = self.pending {
            return match pending {
                Pending::Scan { since } if !self.has_photos() => {
                    Some(since + SLOW_SCAN).filter(|slow| *slow > now.at)
                }
                _ => None,
            };
        }
        if self.timed_out {
            return self.retry_at.filter(|_| self.misses <= RETRY_WAKES);
        }
        if !self.has_photos() || (self.trouble.is_none() && self.total() <= 1) {
            return None;
        }
        let wait = self.due_ms?.saturating_sub(now.unix_ms);
        Some(now.at + Duration::from_millis(wait))
    }

    /// 照片占用的記憶體（位元組，不含 GPU）。
    #[cfg(test)]
    pub fn image_bytes(&self) -> usize {
        let frames = self.frames.iter().flatten();
        frames.map(|f| f.image.byte_len()).sum()
    }
}
