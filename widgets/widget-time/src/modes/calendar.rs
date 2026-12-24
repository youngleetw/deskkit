//! 行事曆模式：今日焦點、月曆、農曆與近期行程。
//!
//! 未連結任何來源時日期與月曆照常顯示，只有行程區說明「請登入帳號」
//! （宿主表示這個版本不能登入時為「未連結行事曆」），也不請宿主同步。

use deskkit_sdk::time::{LocalDateTime, config_pairs, days_from_civil, days_in_month};
use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, ConfigMemory, FONT_BODY_MIN_DIP, FONT_CAPTION_MIN_DIP,
    FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize,
};

use crate::events::{AccountState, EventRow, EventsState, SyncStatus, fit, wrap};
use crate::lunar::{format_lunar_date, format_lunar_short, lunar_from_epoch_day};
use crate::shared::{
    Env, caption, card, card_row, flexible_text, hstack, is_on, text, title, vstack, weekday_text,
};

/// 定期重新同步行程的間隔（毫秒）。
const RESYNC_INTERVAL_MS: u64 = 15 * 60 * 1_000;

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

/// 4×2 與 4×4 左側日期欄寬度 (DIP)。
const DATE_COLUMN_DIP: f32 = 84.0;
/// 6×4 左側焦點欄寬度 (DIP)。
const FOCUS_COLUMN_DIP: f32 = 164.0;
/// 6×4 雙月曆固定的週列數：兩個月的列高與底緣一致。
const XLARGE_MONTH_WEEKS: usize = 6;
/// 行程色條字級 (DIP)：色條高約為字級 1.25 倍，跨滿兩行。
const EVENT_BAR_DIP: f32 = 24.0;
/// 未連結提示前的空色條字級 (DIP)：一行高。
const SIGN_IN_BAR_DIP: f32 = 12.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    AppleSplit,
    MonthGrid,
    LunarFocus,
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
const PANEL_LARGE: PanelSpec = PanelSpec {
    max_rows: 2,
    ..PANEL_MEDIUM
};
const PANEL_WIDE: PanelSpec = PanelSpec {
    max_rows: 4,
    title_units: 2_100,
    detail_units: 2_300,
};
const PANEL_XLARGE: PanelSpec = PanelSpec {
    max_rows: 4,
    title_units: 1_140,
    detail_units: 1_240,
};
/// 2×2 行程標題的寬度預算。
const SMALL_TITLE_UNITS: u32 = 880;

/// 月曆格的字級與列數。
#[derive(Debug, Clone, Copy)]
struct GridSpec {
    day_size: f32,
    header_size: f32,
    gap: f32,
    /// 至少排幾週（雙月並排時兩個月共用同一組列高）
    min_weeks: usize,
    /// 有行程的日期加小圓點；列高放不下圓點時改以強調色標出
    dots: bool,
}

impl GridSpec {
    const fn new(day_size: f32, header_size: f32, gap: f32) -> Self {
        Self {
            day_size,
            header_size,
            gap,
            min_weeks: 0,
            dots: true,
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
    /// 上次喚醒時行程區的可見狀態
    visible_signature: (usize, bool),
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
            visible_signature: (0, false),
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
        let was_showing = self.show_events;
        let mut fingerprint = 0xcbf2_9ce4_8422_2325_u64;
        let (mut source_seen, mut linked) = (false, false);
        for (key, value) in config_pairs(&config) {
            match key {
                "start_monday" => self.start_monday = is_on(value),
                "calendar_show_lunar" => self.show_lunar = is_on(value),
                "show_events" => self.show_events = is_on(value),
                "calendar_display_style" => {
                    self.style = match value {
                        "month_grid" => Style::MonthGrid,
                        "lunar_focus" => Style::LunarFocus,
                        _ => Style::AppleSplit,
                    };
                }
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
        self.show_events && (was_linked || self.has_source) && (changed || !was_showing)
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

    /// 是否到了定期重新同步的時間（隱藏行程或沒有來源時永遠不需要）。
    pub(crate) const fn sync_due(&mut self, now_ms: u64) -> bool {
        if !self.show_events || !self.has_source {
            return false;
        }
        if self.last_sync_ms == 0 {
            // 載入時已要求過同步：從第一次喚醒起算下一輪
            self.last_sync_ms = now_ms;
            return false;
        }
        now_ms.saturating_sub(self.last_sync_ms) >= RESYNC_INTERVAL_MS
    }

    /// 只有跨日、行程結束或狀態訊息出現／過期時才需要重繪。
    pub(crate) fn wakeup(&mut self, env: Env) -> bool {
        let today = Today::at(env);
        let signature = (
            self.upcoming(&today).len(),
            self.account.fresh_message(today.unix_secs).is_some(),
        );
        let changed = self.last_epoch_day != Some(today.date.epoch_day)
            || (self.show_events && signature != self.visible_signature);
        self.last_epoch_day = Some(today.date.epoch_day);
        self.visible_signature = signature;
        changed
    }

    pub(crate) const fn cycle_style(&mut self) {
        self.style = match self.style {
            Style::AppleSplit => Style::MonthGrid,
            Style::MonthGrid => Style::LunarFocus,
            Style::LunarFocus => Style::AppleSplit,
        };
    }

    pub(crate) fn render(&self, size: WidgetSize, env: Env) -> UiNode {
        let today = Today::at(env);
        match size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => self.render_small(&today),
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

    /// 尚未連結任何來源、也沒有行程可列時的說明：灰色的空色條與提示文字。
    fn sign_in_hint(&self, today: &Today) -> Option<UiNode> {
        (self.show_events && !self.has_source && self.upcoming(today).is_empty()).then(|| {
            hstack(
                6.0,
                vec![
                    text("[bar]", SIGN_IN_BAR_DIP, 400, SemanticColor::Tertiary),
                    flexible_text(
                        if self.sign_in_available {
                            SIGN_IN_LABEL
                        } else {
                            NOT_LINKED_LABEL
                        },
                        FONT_SECONDARY_MIN_DIP,
                        500,
                        SemanticColor::Secondary,
                    ),
                    UiNode::Spacer,
                ],
            )
        })
    }

    /// 已連結來源、沒有行程可列時的簡短狀態。
    fn quiet_status(&self) -> Option<&'static str> {
        if !self.show_events || !self.has_source {
            None
        } else if self.events.status == SyncStatus::Failed {
            Some("無法更新行程")
        } else if self.account.needs_reconnect() {
            Some("帳號需要重新連結")
        } else if self.events.status == SyncStatus::Unknown {
            None
        } else {
            Some("沒有行程")
        }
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
        hstack(
            CARD_GAP_COMPACT_DIP,
            vec![
                title(month_name(today.date.month)),
                UiNode::Spacer,
                caption(right),
            ],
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

    const fn is_weekend_column(&self, column: usize) -> bool {
        if self.start_monday {
            column >= 5
        } else {
            column == 0 || column == 6
        }
    }

    /// 7 欄月曆：表頭與當月日期，前後月份的格子留白。
    ///
    /// 今天以 `[today]` 紅圓標示，有行程的日期以 `[dot]` 在數字下加小圓點（小月曆改用強調色）；週末為次要色。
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
                let (tag, color) = match (marked, spec.dots) {
                    (true, false) => ("[center]", SemanticColor::Accent),
                    (marked, _) => (
                        if marked { "[dot]" } else { "[center]" },
                        if self.is_weekend_column(column) {
                            SemanticColor::Secondary
                        } else {
                            SemanticColor::Primary
                        },
                    ),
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

    /// 高度只有一行多的小月曆：需要六週的月份字級略縮，才放得進 2×2 與 4×2。
    fn compact_grid(&self, today: &Today) -> UiNode {
        let size = if self.weeks_needed(today.date.year, today.date.month) > 5 {
            FONT_CAPTION_MIN_DIP
        } else {
            FONT_SECONDARY_MIN_DIP
        };
        self.this_month(
            today,
            GridSpec {
                dots: false,
                ..GridSpec::new(size, FONT_CAPTION_MIN_DIP, 0.0)
            },
        )
    }

    /// 2×2 與 4×2 的月曆卡。橫跨六週的月份放不下標題列：省略標題，
    /// 不讓最後一週壓進卡片內距，也不把字縮到難以辨識。
    fn compact_month(&self, today: &Today, header: UiNode) -> UiNode {
        let mut children = Vec::with_capacity(2);
        if self.weeks_needed(today.date.year, today.date.month) <= 5 {
            children.push(header);
        }
        children.push(self.compact_grid(today));
        card(2.0, children)
    }

    // ---- 2×2 ----

    fn render_small(&self, today: &Today) -> UiNode {
        match self.style {
            Style::MonthGrid => self.compact_month(today, title(month_name(today.date.month))),
            Style::LunarFocus => {
                let mut children = vec![weekday_node(today), day_node(today, 48.0), UiNode::Spacer];
                if let Some(lunar) = self.lunar_short(today) {
                    children.push(Self::moon_line(&lunar, 15.0));
                }
                children.push(caption(year_month(today)));
                card(0.0, children)
            }
            Style::AppleSplit => {
                let next = self
                    .small_next_event(today)
                    .or_else(|| self.sign_in_hint(today));
                let mut children = vec![
                    weekday_node(today),
                    day_node(today, if next.is_some() { 40.0 } else { 48.0 }),
                ];
                children.extend(next);
                children.push(UiNode::Spacer);
                children.push(caption(self.month_and_lunar(today)));
                card(0.0, children)
            }
        }
    }

    /// 2×2 的下一筆行程：色條 + 標題 + 開始時間。
    fn small_next_event(&self, today: &Today) -> Option<UiNode> {
        if !self.show_events || self.account.fresh_message(today.unix_secs).is_some() {
            return None;
        }
        let row = *self.upcoming(today).first()?;
        let when = row.start_label(today.date.epoch_day);
        Some(event_node(row, fit(&row.title, SMALL_TITLE_UNITS), when))
    }

    // ---- 4×2 ----

    fn render_medium(&self, today: &Today) -> UiNode {
        match self.style {
            Style::MonthGrid => self.compact_month(today, self.month_header(today)),
            Style::LunarFocus => {
                let mut hero = vec![day_node(today, 56.0)];
                if let Some(lunar) = self.lunar_short(today) {
                    hero.push(UiNode::Spacer);
                    hero.push(Self::moon_line(&lunar, 20.0));
                }
                card(
                    0.0,
                    vec![
                        weekday_node(today),
                        hstack(12.0, hero),
                        UiNode::Spacer,
                        caption(self.lunar_full(today).map_or_else(
                            || year_month(today),
                            |full| {
                                let year = full.split(' ').next().unwrap_or_default();
                                format!("{} · {year}", year_month(today))
                            },
                        )),
                    ],
                )
            }
            Style::AppleSplit => {
                let mut left = vec![weekday_node(today), day_node(today, 44.0)];
                // 這一欄很窄：較長的提示不畫色條才放得下
                left.extend(self.sign_in_hint(today).map(|hint| {
                    if self.sign_in_available {
                        hint
                    } else {
                        caption(NOT_LINKED_LABEL)
                    }
                }));
                left.push(UiNode::Spacer);
                left.push(caption(month_name(today.date.month)));
                left.extend(self.lunar_short(today).map(caption));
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

    // ---- 4×4 ----

    /// 沒有行程時日期旁的資訊：年月、干支農曆與行程的狀態（未連結來源時為提示文字）。
    fn date_details(&self, today: &Today) -> Vec<UiNode> {
        let mut nodes = vec![text(year_month(today), 15.0, 600, SemanticColor::Primary)];
        nodes.extend(self.lunar_full(today).map(caption));
        nodes.push(self.sign_in_hint(today).unwrap_or_else(|| {
            caption(
                self.quiet_status()
                    .map_or_else(|| day_of_year(today), str::to_string),
            )
        }));
        nodes
    }

    fn render_large(&self, today: &Today) -> UiNode {
        let big_grid = GridSpec::new(16.0, FONT_BODY_MIN_DIP, 2.0);
        if self.style == Style::MonthGrid {
            return card(
                CARD_GAP_COMPACT_DIP,
                vec![self.month_header(today), self.this_month(today, big_grid)],
            );
        }
        if self.style == Style::LunarFocus {
            if let Some(rows) = self.agenda(today, PANEL_WIDE) {
                let mut right = vec![text(year_month(today), 15.0, 600, SemanticColor::Primary)];
                right.extend(self.lunar_full(today).map(caption));
                return card(
                    12.0,
                    vec![
                        focus_row(today, right),
                        UiNode::divider(),
                        vstack(12.0, rows),
                    ],
                );
            }
        }
        let grid = GridSpec::new(14.0, FONT_SECONDARY_MIN_DIP, 1.0);
        match self.agenda(today, PANEL_LARGE) {
            Some(rows) => card(
                CARD_GAP_COMPACT_DIP,
                vec![
                    focus_row(today, rows),
                    hstack(
                        CARD_GAP_COMPACT_DIP,
                        vec![
                            title(month_name(today.date.month)),
                            UiNode::Spacer,
                            caption(self.lunar_short(today).unwrap_or_default()),
                        ],
                    ),
                    self.this_month(today, grid),
                ],
            ),
            None => card(
                12.0,
                vec![
                    focus_row(today, self.date_details(today)),
                    self.this_month(today, grid),
                ],
            ),
        }
    }

    // ---- 6×4 ----

    fn render_xlarge(&self, today: &Today) -> UiNode {
        let (year, month) = (today.date.year, today.date.month);
        let (next_year, next_month) = if month == 12 {
            (year + 1, 1)
        } else {
            (year, month + 1)
        };
        let two_months = |size: f32| {
            let spec = GridSpec {
                min_weeks: XLARGE_MONTH_WEEKS,
                ..GridSpec::new(size, FONT_SECONDARY_MIN_DIP, 2.0)
            };
            let column = |name: UiNode, grid: UiNode| {
                vstack(CARD_GAP_COMPACT_DIP, vec![name, grid]).with_flex_share(1.0)
            };
            [
                column(title(month_name(month)), self.this_month(today, spec)),
                column(
                    flexible_text(
                        month_name(next_month),
                        FONT_BODY_MIN_DIP,
                        600,
                        SemanticColor::Tertiary,
                    ),
                    self.month_grid(next_year, next_month, 0, spec),
                ),
            ]
        };
        if self.style == Style::MonthGrid {
            return card_row(28.0, two_months(15.0).into());
        }

        let mut focus = vec![weekday_node(today), day_node(today, 56.0)];
        if let Some(rows) = self.agenda(today, PANEL_XLARGE) {
            focus.push(vstack(12.0, rows));
            focus.push(UiNode::Spacer);
            focus.push(caption(self.month_and_lunar(today)));
        } else {
            focus.push(UiNode::Spacer);
            focus.push(vstack(4.0, self.date_details(today)));
        }
        let mut columns = vec![vstack(0.0, focus).with_width(FOCUS_COLUMN_DIP)];
        if self.style == Style::LunarFocus {
            columns.push(
                vstack(
                    CARD_GAP_COMPACT_DIP,
                    vec![
                        self.month_header(today),
                        self.this_month(today, GridSpec::new(16.0, FONT_BODY_MIN_DIP, 2.0)),
                    ],
                )
                .with_flex_share(1.0),
            );
        } else {
            columns.extend(two_months(FONT_BODY_MIN_DIP));
        }
        card_row(18.0, columns)
    }
}

/// 渲染當下的本機日期。
#[derive(Debug, Clone, Copy)]
struct Today {
    date: LocalDateTime,
    minute: u16,
    unix_secs: i64,
}

impl Today {
    fn at(env: Env) -> Self {
        let date = LocalDateTime::from_unix_ms(env.now_ms, env.offset_minutes);
        Self {
            date,
            minute: u16::try_from(date.hour * 60 + date.minute).unwrap_or(0),
            unix_secs: i64::try_from(env.now_ms / 1_000).unwrap_or(0),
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

/// 4×4 上半：左為今日焦點，右為行程或日期資訊。
fn focus_row(today: &Today, right: Vec<UiNode>) -> UiNode {
    hstack(
        14.0,
        vec![
            vstack(0.0, vec![weekday_node(today), day_node(today, 44.0)])
                .with_width(DATE_COLUMN_DIP),
            vstack(CARD_GAP_COMPACT_DIP, right).with_flex_share(1.0),
        ],
    )
}

fn event_row(row: &EventRow, today: i64, spec: PanelSpec) -> UiNode {
    let mut detail = row.time_label(today);
    if !row.location.is_empty() {
        detail.push_str(" · ");
        detail.push_str(&row.location);
    }
    event_node(
        row,
        fit(&row.title, spec.title_units),
        fit(&detail, spec.detail_units),
    )
}

/// 來源色條 + 標題 + 時間（地點）。
fn event_node(row: &EventRow, name: String, detail: String) -> UiNode {
    hstack(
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
    )
}
