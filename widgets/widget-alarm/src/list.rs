//! 清單畫面：七種尺寸（矩形見設計簡報 §C.3 與 §0.9）。

#![forbid(unsafe_code)]

use deskkit_sdk::time::LocalDateTime;
use deskkit_sdk::{SemanticColor, UiNode, WidgetSize};

use crate::first_time;
use crate::model::{Alarm, Book, MAX_ALARMS, Note, WEEKDAYS, Zone};
use crate::place::{
    Cell, band, cell, cells, centered, enabled, key, key_at, middle, note, right, row, rule, space,
    stack, text, title,
};

use SemanticColor::{Primary, Secondary, Tertiary, Warning};

/// 畫清單需要的狀態。
#[derive(Debug, Clone, Copy)]
pub struct View<'a> {
    /// 鬧鐘與排程
    pub book: &'a Book,
    /// 時區
    pub zone: Zone,
    /// 目前時間（UNIX ms）
    pub now: u64,
    /// 24 小時制
    pub use_24h: bool,
    /// 使用者正在看的鬧鐘；`None` = 下一個會響的
    pub cursor: Option<u32>,
    /// 使用者翻到的頁；`None` = 下一個鬧鐘所在的頁
    pub page: Option<usize>,
    /// 暫時的說明（長、短兩種寫法），蓋過「多久以後」
    pub flash: Option<(&'static str, &'static str)>,
    /// 稍後提醒的分鐘數
    pub snooze_minutes: u64,
}

/// 大字與小字的時間。
pub struct Clock {
    /// `07:30` 或 `7:30`
    pub digits: String,
    /// 12 小時制的「上午」「下午」
    pub half: Option<&'static str>,
}

impl<'a> View<'a> {
    /// 時間的寫法。
    #[must_use]
    pub fn clock(&self, hour: u8, minute: u8) -> Clock {
        if self.use_24h {
            return Clock {
                digits: format!("{hour:02}:{minute:02}"),
                half: None,
            };
        }
        let twelve = (hour + 11) % 12 + 1;
        Clock {
            digits: format!("{twelve}:{minute:02}"),
            half: Some(if hour < 12 { "上午" } else { "下午" }),
        }
    }

    /// 一行文字的時間（12 小時制前面加上午、下午）。
    #[must_use]
    pub fn clock_text(&self, hour: u8, minute: u8) -> String {
        let clock = self.clock(hour, minute);
        match clock.half {
            None => clock.digits,
            Some(half) => format!("{half} {}", clock.digits),
        }
    }

    fn clock_of(&self, unix_ms: u64) -> String {
        let at = self.zone.local(unix_ms);
        let part = |v: u32| u8::try_from(v).unwrap_or(0);
        self.clock_text(part(at.hour), part(at.minute))
    }

    /// 「今天」「明天」「昨天」「週一」。
    fn day_name(&self, unix_ms: u64) -> String {
        let today = self.zone.local(self.now).epoch_day;
        let at: LocalDateTime = self.zone.local(unix_ms);
        match at.epoch_day - today {
            0 => "今天".to_string(),
            1 => "明天".to_string(),
            -1 => "昨天".to_string(),
            d if (-7..=7).contains(&d) => weekday(&at),
            _ => format!("{}/{}", at.month, at.day),
        }
    }

    /// 還有幾分鐘（以時鐘顯示的分鐘相減）。
    fn minutes_until(&self, at: u64) -> u64 {
        (at / 60_000).saturating_sub(self.now / 60_000)
    }

    /// 「8 小時 12 分後」。
    fn long_wait(&self, at: u64) -> String {
        let minutes = self.minutes_until(at);
        match (minutes / 60, minutes % 60) {
            (0, 0) => "不到 1 分".to_string(),
            (0, m) => format!("{m} 分後"),
            (h, _) if h >= 24 => format!("{} 天後", h / 24),
            (h, 0) => format!("{h} 小時後"),
            (h, m) => format!("{h} 小時 {m} 分後"),
        }
    }

    /// 「8 小時後」。
    fn short_wait(&self, at: u64) -> String {
        let minutes = self.minutes_until(at);
        if (60..24 * 60).contains(&minutes) {
            format!("{} 小時後", minutes / 60)
        } else {
            self.long_wait(at)
        }
    }

    /// 主角位置顯示的鬧鐘：使用者翻到的、剛剛沒有響的、下一個會響的，全部關閉時為最早的。
    #[must_use]
    pub fn focus(&self) -> Option<&'a Alarm> {
        self.cursor
            .and_then(|id| self.book.get(id))
            .or_else(|| {
                self.book
                    .recent_miss(self.now)
                    .and_then(|id| self.book.get(id))
            })
            .or_else(|| self.book.next(self.now, self.zone).map(|(a, _)| a))
            .or_else(|| self.book.alarms().first())
    }

    fn next_id(&self) -> Option<u32> {
        self.book.next(self.now, self.zone).map(|(a, _)| a.id)
    }

    /// 重複與標籤：「平日 · 起床」。
    #[must_use]
    pub fn sub(alarm: &Alarm) -> String {
        if alarm.label.is_empty() {
            alarm.repeat_text()
        } else {
            format!("{} · {}", alarm.repeat_text(), alarm.label)
        }
    }

    /// 要蓋過第二行的結果或稍後提醒。
    fn status(&self, alarm: &Alarm) -> Option<(String, SemanticColor)> {
        if let Some((kind, at)) = self.book.note(alarm.id) {
            return Some(match kind {
                Note::Missed => (
                    format!("{} {} 沒有響", self.day_name(at), self.clock_of(at)),
                    Warning,
                ),
                Note::Asleep => (format!("{} 睡眠中沒響", self.clock_of(at)), Warning),
                Note::InGame => (format!("{} 遊戲中沒響", self.clock_of(at)), Warning),
                Note::Unanswered => (format!("{} 響過，沒有回應", self.clock_of(at)), Secondary),
            });
        }
        let until = self.book.snoozed_until(alarm.id)?;
        Some((format!("稍後到 {}", self.clock_of(until)), Secondary))
    }

    /// 1×2 放得下的寫法，一或兩行。
    fn short_status(&self, alarm: &Alarm) -> Option<(&'static [&'static str], SemanticColor)> {
        match self.book.note(alarm.id) {
            Some((Note::Missed, _)) => Some((&["沒有響"], Warning)),
            Some((Note::Asleep, _)) => Some((&["睡眠中", "沒響"], Warning)),
            Some((Note::InGame, _)) => Some((&["遊戲中", "沒響"], Warning)),
            Some((Note::Unanswered, _)) => Some((&["沒有回應"], Secondary)),
            None => self
                .book
                .snoozed_until(alarm.id)
                .map(|_| (&["稍後提醒"][..], Secondary)),
        }
    }

    fn any_on(&self) -> bool {
        self.book.alarms().iter().any(|a| a.on)
    }

    /// 標題列右邊的一句話：暫時的說明、幾個沒有響、多久以後。
    fn headline(&self, with_wait: bool) -> (String, SemanticColor) {
        if let Some((long, _)) = self.flash {
            return (long.to_string(), Secondary);
        }
        let missed = self.book.missed_count();
        if missed > 0 {
            return (format!("{missed} 個沒有響"), Warning);
        }
        if !with_wait || self.book.alarms().is_empty() {
            return (String::new(), Secondary);
        }
        let wait = self
            .book
            .next(self.now, self.zone)
            .map_or_else(|| "全部關閉".to_string(), |(_, at)| self.long_wait(at));
        (wait, Secondary)
    }

    /// 這一頁的鬧鐘、頁碼與總頁數。
    #[must_use]
    pub fn page_of(&self, rows: usize) -> (&[Alarm], usize, usize) {
        let alarms = self.book.alarms();
        let pages = alarms.len().div_ceil(rows).max(1);
        let auto = || {
            let id = self.focus().map(|a| a.id);
            let index = alarms.iter().position(|a| Some(a.id) == id).unwrap_or(0);
            index / rows
        };
        let page = self.page.unwrap_or_else(auto).min(pages - 1);
        let start = page * rows;
        let end = (start + rows).min(alarms.len());
        (alarms.get(start..end).unwrap_or_default(), page, pages)
    }

    fn row_color(alarm: &Alarm, next: Option<u32>) -> SemanticColor {
        match (alarm.on, next == Some(alarm.id)) {
            (false, _) => Tertiary,
            (true, true) => Primary,
            (true, false) => Secondary,
        }
    }
}

fn weekday(at: &LocalDateTime) -> String {
    let index = usize::try_from(at.weekday).unwrap_or(0).min(6);
    format!("週{}", WEEKDAYS[index])
}

/// 大字時間；12 小時制時前面是小字的上午、下午，與數字的底部對齊。
#[must_use]
pub fn time_node(clock: Clock, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    let digits = text(clock.digits, size, weight, color);
    match clock.half {
        None => digits,
        Some(half) => {
            let drop = (size - HALF_SIZE) * 1.07;
            let rest = (size * 1.335 - drop - 17.0).max(0.0);
            let half = text(half, HALF_SIZE, 500, color);
            let half = stack(0.0, vec![space(drop), half, space(rest)]);
            row(3.0, vec![half, digits, UiNode::Spacer])
        }
    }
}

/// 大字旁邊「上午」「下午」的字級。
const HALF_SIZE: f32 = 11.5;

/// 有標示時點一下就清掉。
fn clearable(v: &View<'_>, alarm: &Alarm, line: UiNode) -> UiNode {
    if v.book.note(alarm.id).is_some() {
        line.clickable(format!("seen:{}", alarm.id))
    } else {
        line
    }
}

fn switch(alarm: &Alarm, action: &str, height: f32) -> UiNode {
    let icon = if alarm.on {
        "switch_on:plain"
    } else {
        "switch_off:plain"
    };
    key(action, "", icon, height)
}

/// 「＋」：新增鬧鐘；已滿時變淡。
#[must_use]
pub fn add_key(book: &Book, height: f32) -> UiNode {
    let icon = enabled("plus", book.alarms().len() < MAX_ALARMS);
    key("add", "", &icon, height)
}

/// 清單頁上每一尺寸有幾列；沒有清單的尺寸為 0。
#[must_use]
pub fn rows_of(size: WidgetSize) -> usize {
    match size {
        WidgetSize::Medium4x2 => 3,
        WidgetSize::Tall2x4 | WidgetSize::Large4x4 => 4,
        WidgetSize::XLarge6x4 => 6,
        _ => 0,
    }
}

/// 清單畫面。
#[must_use]
pub fn render(view: &View<'_>, size: WidgetSize, padding: f32) -> UiNode {
    if view.book.alarms().is_empty() {
        if let Some(bands) = first_time::render(view, size) {
            return stack(padding, bands);
        }
    }
    let bands = match size {
        WidgetSize::Narrow1x2 => narrow(view),
        WidgetSize::Short2x1 => short(view),
        WidgetSize::Medium4x2 => medium(view),
        WidgetSize::Tall2x4 => tall(view),
        WidgetSize::Large4x4 => large(view),
        WidgetSize::XLarge6x4 => return wide(view, padding, overview(view)),
        WidgetSize::Small2x2 => small(view),
    };
    stack(padding, bands)
}

fn narrow(v: &View<'_>) -> Vec<UiNode> {
    let bell = || {
        cells(
            15.0,
            26.0,
            vec![(0.0, text("[bell]", 20.0, 500, Secondary))],
        )
    };
    let Some(alarm) = v.focus() else {
        return vec![
            band(36.0, vec![bell()]),
            band(
                74.0,
                vec![cells(
                    0.0,
                    52.0,
                    vec![
                        (8.0, centered("沒有", 12.0, 500, Secondary)),
                        (24.5, centered("鬧鐘", 12.0, 500, Secondary)),
                    ],
                )],
            ),
            band(
                30.0,
                vec![key_at(0.0, 0.0, 52.0, key("prompt_add", "", "plus", 30.0))],
            ),
        ];
    };
    let clock = v.clock(alarm.hour, alarm.minute);
    let (words, color) = v.short_status(alarm).map_or_else(
        || {
            let next = v.book.next_ring(alarm, v.now, v.zone);
            let day = next.map_or_else(|| "已關閉".to_string(), |at| v.day_name(at));
            (vec![day], Secondary)
        },
        |(lines, c)| (lines.iter().map(ToString::to_string).collect(), c),
    );
    let ink = if alarm.on { Primary } else { Tertiary };
    let lines = words
        .iter()
        .map(|line| centered(line, 12.0, 500, color))
        .collect();
    let lines = clearable(v, alarm, stack(0.0, lines));
    vec![
        band(36.0, vec![bell()]),
        band(74.0, vec![narrow_time(&clock, ink, lines)]),
        band(
            30.0,
            vec![key_at(0.0, 0.0, 52.0, switch(alarm, "toggle_next", 30.0))],
        ),
    ]
}

/// 1×2 的時間與下面的說明；12 小時制的上午、下午在數字上面一行。
#[must_use]
pub fn narrow_time(clock: &Clock, ink: SemanticColor, below: UiNode) -> Cell {
    let digits = centered(&clock.digits, 18.0, 600, ink);
    let items = match clock.half {
        None => vec![(2.0, digits), (28.0, below)],
        Some(half) => vec![
            (0.0, centered(half, 12.0, 500, ink)),
            (15.0, digits),
            (40.0, below),
        ],
    };
    cells(0.0, 52.0, items)
}

fn short(v: &View<'_>) -> Vec<UiNode> {
    let Some(alarm) = v.focus() else {
        return vec![band(
            52.0,
            vec![
                cell(0.0, 13.0, 26.0, text("[bell]", 20.0, 500, Secondary)),
                cells(
                    30.0,
                    76.0,
                    vec![
                        (8.0, text("還沒有鬧鐘", 13.0, 500, Secondary)),
                        (28.0, note("按 ＋ 新增", Tertiary)),
                    ],
                ),
                key_at(110.0, 11.0, 30.0, key("prompt_add", "", "plus", 30.0)),
            ],
        )];
    };
    let (caption, color) = match v.book.note(alarm.id) {
        Some((Note::Missed, at)) => (format!("{} 沒有響", v.clock_of(at)), Warning),
        Some((Note::Asleep, _)) => ("睡眠中沒響".to_string(), Warning),
        Some((Note::InGame, _)) => ("遊戲中沒響".to_string(), Warning),
        Some((Note::Unanswered, _)) => ("響過，沒有回應".to_string(), Secondary),
        None => match v.status(alarm) {
            Some(status) => status,
            None => (
                v.book.next_ring(alarm, v.now, v.zone).map_or_else(
                    || "已關閉".to_string(),
                    |at| format!("{} · {}", v.day_name(at), alarm.repeat_text()),
                ),
                Secondary,
            ),
        },
    };
    let caption = v.flash.map_or(caption, |(_, short)| short.to_string());
    let ink = if alarm.on { Primary } else { Tertiary };
    let time = time_node(v.clock(alarm.hour, alarm.minute), 22.0, 500, ink);
    vec![band(
        52.0,
        vec![
            cells(
                0.0,
                104.0,
                vec![
                    (2.0, time),
                    (32.0, clearable(v, alarm, note(caption, color))),
                ],
            ),
            key_at(110.0, 11.0, 30.0, switch(alarm, "toggle_next", 30.0)),
        ],
    )]
}

/// 大字時間上方的標題與右上角的 ＋；12 小時制的大字需要整列的寬度。
fn small_top(v: &View<'_>, heading: UiNode, hero: UiNode) -> UiNode {
    band(
        64.0,
        vec![
            cells(0.0, 98.0, vec![(2.0, heading), (21.0, hero)]),
            key_at(100.0, 0.0, 28.0, add_key(v.book, 28.0)),
        ],
    )
}

fn small(v: &View<'_>) -> Vec<UiNode> {
    let Some(alarm) = v.focus() else {
        // 沒有鬧鐘時由 `first_time` 繪製
        return Vec::new();
    };
    let alarms = v.book.alarms();
    let index = alarms.iter().position(|a| a.id == alarm.id).unwrap_or(0) + 1;
    let heading = row(
        6.0,
        vec![
            title("鬧鐘"),
            note(format!("{index}/{}", alarms.len()), Tertiary),
            UiNode::Spacer,
        ],
    );
    let (when, color) = match (v.flash, v.status(alarm)) {
        (Some((_, short)), _) => (short.to_string(), Secondary),
        (None, Some(status)) => status,
        (None, None) => {
            let next = v.book.next_ring(alarm, v.now, v.zone);
            let off = if v.any_on() {
                "已關閉"
            } else {
                "全部關閉"
            };
            (
                next.map_or_else(
                    || off.to_string(),
                    |at| format!("{} · {}", v.day_name(at), v.short_wait(at)),
                ),
                Secondary,
            )
        }
    };
    let ink = if alarm.on { Primary } else { Tertiary };
    let size = if v.use_24h { 32.0 } else { 28.0 };
    let hero = time_node(v.clock(alarm.hour, alarm.minute), size, 500, ink);
    let lines = stack(
        0.0,
        vec![
            note(when, color),
            text(View::sub(alarm), 11.5, 500, Tertiary),
        ],
    );
    let lines = cell(0.0, 0.0, 128.0, clearable(v, alarm, lines));
    let next = plain("next", alarms.len() > 1);
    let controls = vec![
        key_at(0.0, 0.0, 52.0, switch(alarm, "toggle_next", 30.0)),
        key_at(56.0, 0.0, 38.0, key("view_next", "", &next, 30.0)),
        key_at(98.0, 0.0, 30.0, key("edit_shown", "", "more:plain", 30.0)),
    ];
    vec![
        small_top(v, heading, hero),
        band(34.0, vec![lines]),
        band(30.0, controls),
    ]
}

fn plain(icon: &str, active: bool) -> String {
    enabled(&format!("{icon}:plain"), active)
}

fn medium(v: &View<'_>) -> Vec<UiNode> {
    let (shown, _, pages) = v.page_of(3);
    let (headline, color) = v.headline(true);
    let head = note(headline, color);
    let mut top = vec![
        cell(0.0, 5.0, 60.0, title("鬧鐘")),
        cell(60.0, 6.0, 172.0, right(head)),
    ];
    if pages > 1 {
        let more = key("page_cycle", "", "chevron_down", 28.0);
        top.push(key_at(240.0, 0.0, 28.0, more));
    }
    top.push(key_at(276.0, 0.0, 28.0, add_key(v.book, 28.0)));
    let mut bands = vec![band(28.0, top), band(4.0, Vec::new())];
    let next = v.next_id();
    for alarm in shown {
        let (line, color) = v.status(alarm).unwrap_or_else(|| {
            let color = if alarm.on { Secondary } else { Tertiary };
            (View::sub(alarm), color)
        });
        let time = row_time(v, alarm, next);
        let line = clearable(v, alarm, note(line, color));
        bands.push(band(
            32.0,
            vec![
                cell(0.0, middle(32.0, &time), 72.0, time),
                cell(74.0, middle(32.0, &line), 142.0, line),
                key_at(
                    222.0,
                    2.0,
                    34.0,
                    switch(alarm, &format!("toggle:{}", alarm.id), 28.0),
                ),
                key_at(
                    276.0,
                    2.0,
                    28.0,
                    key(&format!("edit:{}", alarm.id), "", "more:plain", 28.0),
                ),
            ],
        ));
    }
    bands
}

fn row_time(v: &View<'_>, alarm: &Alarm, next: Option<u32>) -> UiNode {
    let size = if v.use_24h { 20.0 } else { 16.0 };
    time_node(
        v.clock(alarm.hour, alarm.minute),
        size,
        500,
        View::row_color(alarm, next),
    )
}

/// 上一頁、下一頁；只有一頁時沒有。
fn pager(y: f32, x: (f32, f32), side: f32, page: usize, pages: usize) -> Vec<Cell> {
    if pages < 2 {
        return Vec::new();
    }
    vec![
        key_at(
            x.0,
            y,
            side,
            key("page_prev", "", &plain("chevron_left", page > 0), side),
        ),
        key_at(
            x.1,
            y,
            side,
            key(
                "page_next",
                "",
                &plain("chevron_right", page + 1 < pages),
                side,
            ),
        ),
    ]
}

/// 2×4 上半部：標題、大字時間與下面一行，y 0–94。
#[must_use]
pub fn tall_top(heading: UiNode, corner: Option<Cell>, hero: UiNode, line: UiNode) -> Vec<UiNode> {
    let mut head = vec![cell(0.0, 5.0, 96.0, heading)];
    head.extend(corner);
    vec![
        band(28.0, head),
        band(46.0, vec![cell(0.0, 0.0, 128.0, hero)]),
        band(
            20.0,
            vec![cells(
                0.0,
                128.0,
                vec![(0.0, line), (18.0, UiNode::divider())],
            )],
        ),
    ]
}

fn tall(v: &View<'_>) -> Vec<UiNode> {
    let (shown, page, pages) = v.page_of(4);
    let corner = Some(key_at(100.0, 0.0, 28.0, add_key(v.book, 28.0)));
    let (hero, line) = match v.focus() {
        None => (UiNode::Spacer, UiNode::Spacer),
        Some(alarm) => {
            let at = v.book.next_ring(alarm, v.now, v.zone);
            let (when, color) = match (v.flash, v.status(alarm)) {
                (Some((_, short)), _) => (short.to_string(), Secondary),
                (None, Some(status)) => status,
                (None, None) => (
                    at.map_or_else(
                        || "全部關閉".to_string(),
                        |at| format!("{} · {}", v.day_name(at), v.short_wait(at)),
                    ),
                    Secondary,
                ),
            };
            let ink = if alarm.on { Primary } else { Tertiary };
            let size = if v.use_24h { 34.0 } else { 30.0 };
            let clock = v.clock(alarm.hour, alarm.minute);
            let line = clearable(v, alarm, note(when, color));
            (time_node(clock, size, 500, ink), line)
        }
    };
    let mut bands = tall_top(title("鬧鐘"), corner, hero, line);
    let next = v.next_id();
    for alarm in shown {
        bands.push(tall_row(
            v,
            alarm,
            next,
            vec![
                key_at(
                    60.0,
                    0.0,
                    34.0,
                    switch(alarm, &format!("toggle:{}", alarm.id), 28.0),
                ),
                key_at(
                    100.0,
                    0.0,
                    28.0,
                    key(&format!("edit:{}", alarm.id), "", "more:plain", 28.0),
                ),
            ],
        ));
    }
    #[allow(clippy::cast_precision_loss)] // 最多 4 列
    let rest = 180.0 - 45.0 * shown.len() as f32;
    bands.push(band(rest, Vec::new()));
    let mut foot = pager(0.0, (0.0, 98.0), 30.0, page, pages);
    if !foot.is_empty() {
        let place = format!("{}/{pages}", page + 1);
        let place = centered(&place, 12.0, 500, Secondary);
        foot.insert(1, cell(30.0, 7.0, 68.0, place));
    }
    bands.push(band(30.0, foot));
    bands
}

/// 2×4 的一列：時間與鍵一行，重複與標籤一行。
#[must_use]
pub fn tall_row(v: &View<'_>, alarm: &Alarm, next: Option<u32>, keys: Vec<Cell>) -> UiNode {
    let (line, color) = v
        .status(alarm)
        .unwrap_or_else(|| (View::sub(alarm), Tertiary));
    let ink = View::row_color(alarm, next);
    let clock = v.clock(alarm.hour, alarm.minute);
    let time = match clock.half {
        None => text(clock.digits, 17.0, 600, ink),
        // 開關前面只有 60 寬：字小一點，仍是同一行
        Some(half) => row(
            1.0,
            vec![
                text(half, HALF_SIZE, 500, ink),
                text(clock.digits, 12.5, 600, ink),
                UiNode::Spacer,
            ],
        ),
    };
    let line = text(line, 11.5, 500, color);
    let line = if keys.is_empty() {
        line
    } else {
        clearable(v, alarm, line)
    };
    let mut cells = vec![cell(0.0, middle(28.0, &time), 60.0, time)];
    cells.extend(keys);
    UiNode::VStack {
        gap: 0.0,
        padding: 0.0,
        children: vec![
            band(28.0, cells),
            band(17.0, vec![cell(0.0, 0.0, 128.0, line)]),
        ],
    }
}

/// 一到日七個字，會響的日子深、其餘淡；只響一次寫字。
#[must_use]
pub fn day_letters(alarm: &Alarm) -> UiNode {
    if alarm.days == 0 {
        return note("只響一次", if alarm.on { Secondary } else { Tertiary });
    }
    let letter = |i: usize| {
        let rings = alarm.on && alarm.days & (1 << i) != 0;
        note(WEEKDAYS[i], if rings { Primary } else { Tertiary }).with_width(13.0)
    };
    let mut letters: Vec<UiNode> = (0..7).map(letter).collect();
    letters.push(UiNode::Spacer);
    row(2.0, letters)
}

/// 4×4 一列的高度：兩行共 35，其餘是與下一列的距離。
pub const LARGE_ROW: f32 = 43.0;
/// 6×4 一列的高度。
pub const WIDE_ROW: f32 = 41.0;

/// 4×4 與 6×4 的一列（兩行）：`x` 為時間、名稱與兩個鍵的左緣；`keys` 為否時只看不能按。
#[must_use]
pub fn big_row(
    v: &View<'_>,
    alarm: &Alarm,
    next: Option<u32>,
    height: f32,
    x: [f32; 4],
    keys: bool,
) -> UiNode {
    let time = row_time(v, alarm, next);
    let name = text(
        name_of(alarm),
        12.8,
        500,
        if alarm.on { Primary } else { Tertiary },
    );
    let detail = match v.status(alarm) {
        None => day_letters(alarm),
        Some((line, color)) if keys => clearable(v, alarm, note(line, color)),
        Some((line, color)) => note(line, color),
    };
    let mut cells = vec![
        cell(x[0], middle(35.0, &time), 74.0, time),
        cells_two(x[1], x[2] - x[1] - 8.0, name, detail),
    ];
    if keys {
        cells.push(key_at(
            x[2],
            3.0,
            34.0,
            switch(alarm, &format!("toggle:{}", alarm.id), 28.0),
        ));
        cells.push(key_at(
            x[3],
            3.0,
            28.0,
            key(&format!("edit:{}", alarm.id), "", "more:plain", 28.0),
        ));
    }
    band(height, cells)
}

/// 標籤；沒有標籤時寫「鬧鐘」。
#[must_use]
pub fn name_of(alarm: &Alarm) -> &str {
    if alarm.label.is_empty() {
        "鬧鐘"
    } else {
        &alarm.label
    }
}

/// 上下緊鄰的兩行。
#[must_use]
pub fn cells_two(x: f32, w: f32, first: UiNode, second: UiNode) -> Cell {
    cells(x, w, vec![(0.0, first), (18.0, second)])
}

/// 「7 個鬧鐘 · 5 個開啟」。
fn totals(book: &Book) -> String {
    let all = book.alarms();
    if all.is_empty() {
        return String::new();
    }
    let on = all.iter().filter(|a| a.on).count();
    format!("{} 個鬧鐘 · {on} 個開啟", all.len())
}

/// 4×4 上半部：大字時間與右邊三行，y 28–100。
#[must_use]
pub fn large_top(hero: UiNode, lines: [UiNode; 3]) -> Vec<UiNode> {
    let [first, second, third] = lines;
    vec![
        band(
            64.0,
            vec![
                cell(0.0, 4.0, 146.0, hero),
                cells(
                    150.0,
                    154.0,
                    vec![(5.0, first), (24.0, second), (42.0, third)],
                ),
            ],
        ),
        band(8.0, vec![rule(0.0, 3.5, 304.0)]),
    ]
}

fn large(v: &View<'_>) -> Vec<UiNode> {
    let (shown, page, pages) = v.page_of(rows_of(WidgetSize::Large4x4));
    let (headline, color) = v.headline(false);
    let mut bands = vec![band(
        28.0,
        vec![
            cell(0.0, 5.0, 60.0, title("鬧鐘")),
            cell(60.0, 6.0, 208.0, right(note(headline, color))),
            key_at(276.0, 0.0, 28.0, add_key(v.book, 28.0)),
        ],
    )];
    let next = v.book.next(v.now, v.zone);
    match next.map(|(a, _)| a).or_else(|| v.book.alarms().first()) {
        None => bands.push(band(72.0, Vec::new())),
        Some(alarm) => {
            let ink = if alarm.on { Primary } else { Tertiary };
            let size = if v.use_24h { 40.0 } else { 34.0 };
            let hero = time_node(v.clock(alarm.hour, alarm.minute), size, 500, ink);
            let name = if alarm.label.is_empty() {
                "下一個鬧鐘"
            } else {
                &alarm.label
            };
            let when = next.map_or_else(
                || "全部關閉".to_string(),
                |(_, at)| format!("{} · {}", v.dated(at), v.long_wait(at)),
            );
            bands.extend(large_top(
                hero,
                [
                    text(name, 13.0, 600, ink),
                    note(when, Secondary),
                    note(alarm.repeat_text(), Tertiary),
                ],
            ));
        }
    }
    let next = v.next_id();
    for alarm in shown {
        bands.push(big_row(
            v,
            alarm,
            next,
            LARGE_ROW,
            [0.0, 76.0, 226.0, 276.0],
            true,
        ));
    }
    #[allow(clippy::cast_precision_loss)] // 最多 4 列
    bands.push(band(176.0 - LARGE_ROW * shown.len() as f32, Vec::new()));
    let mut foot = vec![cell(0.0, 6.0, 200.0, note(totals(v.book), Tertiary))];
    foot.extend(pager(0.0, (244.0, 276.0), 28.0, page, pages));
    bands.push(band(28.0, foot));
    bands
}

impl View<'_> {
    /// 「明天 週五」；更遠的日子只寫星期。
    fn dated(&self, at: u64) -> String {
        let name = self.day_name(at);
        if name.starts_with('週') {
            return name;
        }
        format!("{name} {}", weekday(&self.zone.local(at)))
    }
}

/// 「接下來」與最多三次響鈴，每行高 20、寬 140。
#[must_use]
pub fn coming(v: &View<'_>) -> Vec<UiNode> {
    let mut lines = vec![band(
        20.0,
        vec![cell(0.0, 0.0, 140.0, text("接下來", 12.0, 600, Secondary))],
    )];
    // 只響一次的正在響或稍後中：響完就關閉，沒有下一次
    let last = |a: &Alarm| {
        let ringing = v.book.ringing().is_some_and(|r| r.alarms.contains(&a.id));
        a.days == 0 && (ringing || v.book.snoozed_until(a.id).is_some())
    };
    let mut coming = v.book.coming(v.now, v.zone, 3 + MAX_ALARMS);
    coming.retain(|(_, a)| !last(a));
    coming.truncate(3);
    if coming.is_empty() {
        let line = note("沒有其他鬧鐘要響", Tertiary);
        lines.push(band(20.0, vec![cell(0.0, 2.0, 140.0, line)]));
    }
    let w = if v.use_24h { 72.0 } else { 90.0 };
    for (at, alarm) in coming {
        let when = format!("{} {}", v.day_name(at), v.clock_of(at));
        lines.push(band(
            20.0,
            vec![
                cell(0.0, 2.0, w, note(when, Primary)),
                cell(
                    w + 2.0,
                    2.0,
                    138.0 - w,
                    right(note(name_of(alarm), Secondary)),
                ),
            ],
        ));
    }
    lines
}

/// 6×4 左欄（寬 140，高 304）：下一個鬧鐘、接下來三次、本週每天幾個。
fn overview(v: &View<'_>) -> Vec<UiNode> {
    let next = v.book.next(v.now, v.zone);
    let Some(alarm) = next.map(|(a, _)| a).or_else(|| v.book.alarms().first()) else {
        return Vec::new();
    };
    let ink = if alarm.on { Primary } else { Tertiary };
    let size = if v.use_24h { 44.0 } else { 36.0 };
    let hero = time_node(v.clock(alarm.hour, alarm.minute), size, 500, ink);
    let mut lines = vec![(0.0, title("下一個鬧鐘")), (26.0, hero)];
    // 全部關閉時少一行「多久以後」，下面的跟著往上
    let top = if let Some((_, at)) = next {
        lines.extend([
            (89.0, text(v.dated(at), 13.0, 500, ink)),
            (110.0, note(v.long_wait(at), Secondary)),
            (130.0, note(View::sub(alarm), Tertiary)),
        ]);
        154.0
    } else {
        lines.extend([
            (89.0, text("全部關閉", 13.0, 500, ink)),
            (110.0, note(View::sub(alarm), Tertiary)),
        ]);
        142.0
    };
    let coming = coming(v);
    #[allow(clippy::cast_precision_loss)] // 最多 4 行
    let spare = 234.0 - top - 20.0 * coming.len() as f32;
    let mut bands = vec![band(top, vec![cells(0.0, 140.0, lines)])];
    bands.extend(coming);
    // 次數少時把空出來的高度分在「本週」上下，不集中成一個洞
    bands.push(band(spare / 2.0, Vec::new()));
    let today = usize::try_from(v.zone.local(v.now).weekday).unwrap_or(0);
    let counts = v.book.week_counts(v.now, v.zone);
    let across = |pick: &dyn Fn(usize) -> UiNode| {
        let mut x = 0.0;
        let mut out = Vec::with_capacity(7);
        for i in 0..7 {
            out.push(cell(x, 0.0, 20.0, pick(i)));
            x += 20.0;
        }
        out
    };
    bands.push(band(
        28.0,
        vec![cell(0.0, 8.0, 140.0, text("本週", 12.0, 600, Secondary))],
    ));
    bands.push(band(
        20.0,
        across(&|i| {
            let (weight, color) = if i == today {
                (600, Primary)
            } else {
                (500, Secondary)
            };
            centered(WEEKDAYS[i], 12.0, weight, color)
        }),
    ));
    bands.push(band(
        22.0,
        across(&|i| {
            let count = if counts[i] == 0 {
                "–".to_string()
            } else {
                counts[i].to_string()
            };
            centered(&count, 11.5, 500, Tertiary)
        }),
    ));
    bands
}

/// 6×4：左欄由呼叫端決定（清單或響鈴），右欄是全部鬧鐘。
#[must_use]
pub fn wide(v: &View<'_>, padding: f32, left: Vec<UiNode>) -> UiNode {
    let (shown, page, pages) = v.page_of(rows_of(WidgetSize::XLarge6x4));
    let (headline, color) = v.headline(false);
    let mut list = vec![band(
        28.0,
        vec![
            cell(0.0, 5.0, 80.0, title("全部鬧鐘")),
            cell(80.0, 6.0, 192.0, right(note(headline, color))),
            key_at(280.0, 0.0, 28.0, add_key(v.book, 28.0)),
        ],
    )];
    let next = v.next_id();
    for alarm in shown {
        list.push(big_row(
            v,
            alarm,
            next,
            WIDE_ROW,
            [0.0, 76.0, 240.0, 280.0],
            true,
        ));
    }
    #[allow(clippy::cast_precision_loss)] // 最多 6 列
    list.push(band(248.0 - WIDE_ROW * shown.len() as f32, Vec::new()));
    let mut foot = vec![cell(0.0, 6.0, 200.0, note(totals(v.book), Tertiary))];
    foot.extend(pager(0.0, (248.0, 280.0), 28.0, page, pages));
    list.push(band(28.0, foot));
    split(padding, (140.0, left), (308.0, list), true)
}

/// 左右兩欄；`line` 決定中間有沒有直線。
#[must_use]
pub fn split(
    padding: f32,
    left: (f32, Vec<UiNode>),
    right: (f32, Vec<UiNode>),
    line: bool,
) -> UiNode {
    let gap = |w: f32| stack(0.0, Vec::new()).with_width(w);
    let middle = 480.0 - left.0 - right.0;
    let mut children = vec![stack(0.0, left.1).with_width(left.0)];
    if line {
        children.push(gap(middle / 2.0));
        children.push(UiNode::v_divider());
        children.push(gap(middle / 2.0 - 1.0));
    } else {
        children.push(gap(middle));
    }
    children.push(stack(0.0, right.1).with_width(right.0));
    UiNode::HStack {
        gap: 0.0,
        padding,
        children,
    }
}
