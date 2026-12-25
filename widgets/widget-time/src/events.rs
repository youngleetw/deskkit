//! 宿主回寫的行程資料（`calendar_events_state`）與帳號狀態（`calendar_account_state`）解析。
//!
//! 小工具位於沙盒內、沒有網路：行程由宿主背景執行緒抓取後以單行線路字串回寫。
//! 這裡只會收到行程資料與「已連結／未連結」狀態，不會收到任何權杖。

use deskkit_sdk::SemanticColor;

use deskkit_sdk::time::{civil_from_days, days_from_civil, days_in_month};

use crate::shared::weekday_text;

/// 最多保留的行程筆數（與宿主端上限一致）。
const MAX_ROWS: usize = 20;
/// 標題與地點保留的字元上限。
const MAX_TITLE_CHARS: usize = 81;
/// 月曆標記最多涵蓋的天數。
const MAX_MARK_DAYS: usize = 100;
/// 狀態訊息在卡面停留的秒數。
const MESSAGE_TTL_SECS: i64 = 150;

/// 單一行程列（日期與時間皆為本機時區）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EventRow {
    /// 顯示日期（epoch 天數）
    pub day: i64,
    /// 開始的當日分鐘；`None` 表示全天
    pub start: Option<u16>,
    /// 結束的當日分鐘（同日結束才有）
    pub end: Option<u16>,
    /// 來源代碼：`i` = ICS、`g` = Google、`m` = Microsoft
    pub source: char,
    /// 標題
    pub title: String,
    /// 地點（可為空）
    pub location: String,
    /// 行程自己附的網頁（宿主檢查過的 https 連結；可為空）
    pub link: String,
    /// 點過這一列之後的狀態
    pub press: Press,
}

/// 點行程開啟網頁的進度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Press {
    /// 沒有點過
    #[default]
    None,
    /// 顯示網域，等第二次點擊
    Ask,
    /// 已請宿主開啟
    Opening,
}

/// Google 與 Microsoft 帳號行程自己的網頁：由服務產生，不是邀請人填的。
const ACCOUNT_HOSTS: [&str; 5] = [
    "calendar.google.com",
    "www.google.com",
    "outlook.live.com",
    "outlook.office.com",
    "outlook.office365.com",
];

impl EventRow {
    /// 來源對應的直條顏色。
    pub(crate) const fn color(&self) -> SemanticColor {
        match self.source {
            'g' => SemanticColor::Accent,
            'm' => SemanticColor::Success,
            _ => SemanticColor::Warning,
        }
    }

    /// 連結的網域；沒有連結時為 `None`。
    pub(crate) fn host(&self) -> Option<&str> {
        let rest = self.link.strip_prefix("https://")?;
        rest.split(['/', '?', '#']).next().filter(|h| !h.is_empty())
    }

    /// 連結是帳號服務自己的行程頁面，點一次就開啟。
    pub(crate) fn link_is_from_account(&self) -> bool {
        matches!(self.source, 'g' | 'm') && self.host().is_some_and(|h| ACCOUNT_HOSTS.contains(&h))
    }

    /// 點過之後要顯示的 `(說明, 網域)`；網域的寬度不超過 `units`。
    pub(crate) fn press_text(&self, units: u32) -> Option<(&'static str, String)> {
        let label = match self.press {
            Press::None => return None,
            Press::Ask => "再按一次開啟",
            Press::Opening => "正在開啟",
        };
        Some((label, fit_host(self.host()?, units)?))
    }

    /// 在 `today` 的 `minute_now` 時是否仍值得顯示（尚未結束）。
    fn is_upcoming(&self, today: i64, minute_now: u16) -> bool {
        if self.day != today {
            return self.day > today;
        }
        match (self.start, self.end) {
            (None, _) => true,
            (Some(_), Some(end)) => end > minute_now,
            (Some(start), None) => start.saturating_add(60) > minute_now,
        }
    }

    /// 精簡時間說明（只取開始時間，用於 2x2 窄卡）：今天為「17:00」或「全天」，
    /// 明天為「明天」或「明天 10:00」，之後為「12/21 週一」。
    pub(crate) fn start_label(&self, today: i64) -> String {
        let clock = self.start.map(|m| format!("{}:{:02}", m / 60, m % 60));
        match (self.day - today, clock) {
            (0, Some(clock)) => clock,
            (0, None) => "全天".to_string(),
            (1, Some(clock)) => format!("明天 {clock}"),
            (1, None) => "明天".to_string(),
            _ => {
                let (_, month, dom) = civil_from_days(self.day);
                format!("{month}/{dom} {}", weekday_text(self.day))
            }
        }
    }

    /// 1×2 直條用的一個詞：今天為「17:00」或「全天」，明天為「明天」，之後為「12/21」。
    pub(crate) fn tiny_label(&self, today: i64) -> String {
        match (self.day - today, self.start) {
            (0, Some(start)) => format!("{}:{:02}", start / 60, start % 60),
            (0, None) => "全天".to_string(),
            (1, _) => "明天".to_string(),
            _ => {
                let (_, month, dom) = civil_from_days(self.day);
                format!("{month}/{dom}")
            }
        }
    }

    /// 時間說明文字（今天只顯示時間；明天與之後加上日期前綴）。
    pub(crate) fn time_label(&self, today: i64) -> String {
        let clock = |m: u16| format!("{}:{:02}", m / 60, m % 60);
        let time = match (self.start, self.end) {
            (None, _) => None,
            (Some(start), Some(end)) if end > start => {
                Some(format!("{}–{}", clock(start), clock(end)))
            }
            (Some(start), _) => Some(clock(start)),
        };
        let prefix = match self.day - today {
            0 => None,
            1 => Some("明天".to_string()),
            _ => {
                let (_, month, dom) = civil_from_days(self.day);
                Some(format!("{month}/{dom}"))
            }
        };
        match (prefix, time) {
            (None, None) => "全天".to_string(),
            (None, Some(time)) => time,
            // 全天行程沒有時間可顯示：一天後的日期補上星期，方便辨識
            (Some(prefix), None) if self.day - today > 1 => {
                format!("{prefix} {}", weekday_text(self.day))
            }
            (Some(prefix), None) => prefix,
            (Some(prefix), Some(time)) => format!("{prefix} {time}"),
        }
    }
}

/// 放得進 `units` 的網域；放不下時從前面整段省略，保留能說明是哪個網站的部分。
///
/// 絕不從一段的中間切開：`evilgoogle.com` 不能看起來像 `google.com`。連網站名稱都放不下時為 `None`。
pub(crate) fn fit_host(host: &str, units: u32) -> Option<String> {
    if text_units(host) <= units {
        return Some(host.to_string());
    }
    let labels: Vec<&str> = host.split('.').collect();
    // `example.co.uk` 要留三段，其他網站留兩段
    let suffix = labels.iter().rev().nth(1).is_some_and(|l| l.len() <= 3);
    let least = if suffix { 3 } else { 2 };
    (1..labels.len())
        .take_while(|dropped| labels.len() - dropped >= least)
        .map(|dropped| format!("…{}", labels[dropped..].join(".")))
        .find(|text| text_units(text) <= units)
}

/// 估算單一字元的顯示寬度（百分之一 em）。沙盒內無法量測字型，僅用於預先截斷過長文字。
fn char_units(ch: char) -> u32 {
    match ch {
        ' ' | '.' | ',' | ':' | ';' | '!' | '|' | '\'' | 'i' | 'j' | 'l' | 't' | 'f' | 'I' => 32,
        '·' | '(' | ')' | '[' | ']' | '-' | '/' | 'r' => 40,
        'M' | 'W' => 100,
        'm' | 'w' | '@' | '%' => 90,
        'A'..='Z' => 70,
        '\u{0}'..='\u{7f}' | '–' | '—' => 58,
        '\u{80}'..='\u{2e7f}' => 62,
        _ => 100,
    }
}

/// 估算文字寬度（百分之一 em）。
pub(crate) fn text_units(text: &str) -> u32 {
    text.chars().map(char_units).sum()
}

/// 把文字截斷到指定寬度內（超出時以「…」結尾），讓行程列的寬度不受內容長度影響。
pub(crate) fn fit(text: &str, max_units: u32) -> String {
    if text_units(text) <= max_units {
        return text.to_string();
    }
    let budget = max_units.saturating_sub(100);
    let mut used = 0;
    let mut out = String::new();
    for ch in text.chars() {
        used += char_units(ch);
        if used > budget {
            break;
        }
        out.push(ch);
    }
    let mut out = out.trim_end().to_string();
    out.push('…');
    out
}

/// 把文字依寬度折成最多 `max_lines` 行（最後一行過長時截斷）。
pub(crate) fn wrap(text: &str, max_units: u32, max_lines: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut used = 0;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        let width = char_units(ch);
        if used + width > max_units && !current.is_empty() {
            if lines.len() + 1 >= max_lines {
                current.push(ch);
                current.extend(chars);
                lines.push(fit(current.trim(), max_units));
                return lines;
            }
            // 優先在空白處換行，避免把英文單字切成兩半
            let tail = match current.rfind(' ') {
                Some(space) if space > 0 && ch != ' ' => current.split_off(space),
                _ => String::new(),
            };
            lines.push(current.trim().to_string());
            current = tail.trim_start().to_string();
            used = text_units(&current);
        }
        current.push(ch);
        used += width;
    }
    if !current.trim().is_empty() {
        lines.push(current.trim().to_string());
    }
    lines
}

/// 最近一次同步的結果分類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SyncStatus {
    /// 尚未收到任何同步結果
    #[default]
    Unknown,
    /// 沒有設定任何來源
    NoSource,
    /// 全部來源成功
    Ok,
    /// 部分來源失敗
    Partial,
    /// 全部來源失敗
    Failed,
}

/// 已解析的行程狀態。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct EventsState {
    /// 宿主回報的本機 UTC 偏移（分鐘）
    pub tz_minutes: Option<i32>,
    /// 同步結果
    pub status: SyncStatus,
    marks_base: i64,
    marks: Vec<bool>,
    rows: Vec<EventRow>,
}

fn parse_compact_date(text: &str) -> Option<i64> {
    if text.len() != 8 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let year: i64 = text.get(0..4)?.parse().ok()?;
    let month: u32 = text.get(4..6)?.parse().ok()?;
    let day: u32 = text.get(6..8)?.parse().ok()?;
    ((1..=12).contains(&month) && (1..=days_in_month(year, month)).contains(&day))
        .then(|| days_from_civil(year, month, day))
}

fn parse_clock(text: &str) -> Option<u16> {
    if text.len() != 4 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hours: u16 = text.get(0..2)?.parse().ok()?;
    let minutes: u16 = text.get(2..4)?.parse().ok()?;
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

fn parse_row(text: &str) -> Option<EventRow> {
    let mut cols = text.splitn(7, '|');
    let day = parse_compact_date(cols.next()?)?;
    let start_raw = cols.next()?;
    let start = if start_raw == "A" {
        None
    } else {
        Some(parse_clock(start_raw)?)
    };
    let end = parse_clock(cols.next()?).filter(|_| start.is_some());
    let source = cols.next()?.chars().next().unwrap_or('i');
    let title: String = cols.next()?.chars().take(MAX_TITLE_CHARS).collect();
    let location: String = cols
        .next()
        .unwrap_or("")
        .chars()
        .take(MAX_TITLE_CHARS)
        .collect();
    let link = cols
        .next()
        .filter(|link| link.starts_with("https://"))
        .unwrap_or("");
    Some(EventRow {
        day,
        start,
        end,
        source,
        title,
        location,
        link: link.to_string(),
        press: Press::None,
    })
}

impl EventsState {
    /// 解析 `v1;tz=…;at=…;st=…;marks=<YYYYMMDD>:<0/1…>;ev=…` 線路字串；版本不符時回傳 `None`。
    pub(crate) fn parse(wire: &str) -> Option<Self> {
        let mut fields = wire.trim().split(';');
        if fields.next()? != "v1" {
            return None;
        }
        let mut state = Self::default();
        for field in fields {
            let Some((key, value)) = field.split_once('=') else {
                continue;
            };
            match key {
                "tz" => {
                    state.tz_minutes = value
                        .parse::<i32>()
                        .ok()
                        .filter(|tz| (-14 * 60..=14 * 60).contains(tz));
                }
                "st" => {
                    state.status = match value {
                        "ok" => SyncStatus::Ok,
                        "partial" => SyncStatus::Partial,
                        "err" => SyncStatus::Failed,
                        "none" => SyncStatus::NoSource,
                        _ => SyncStatus::Unknown,
                    };
                }
                "marks" => {
                    if let Some((base, bits)) = value.split_once(':') {
                        if let Some(day) = parse_compact_date(base) {
                            state.marks_base = day;
                            state.marks = bits
                                .bytes()
                                .take(MAX_MARK_DAYS)
                                .map(|b| b == b'1')
                                .collect();
                        }
                    }
                }
                "ev" if state.rows.len() < MAX_ROWS => state.rows.extend(parse_row(value)),
                _ => {}
            }
        }
        Some(state)
    }

    /// 全部行程（依宿主排序）。
    pub(crate) fn rows(&self) -> &[EventRow] {
        &self.rows
    }

    /// 可修改的全部行程。
    pub(crate) fn rows_mut(&mut self) -> &mut [EventRow] {
        &mut self.rows
    }

    /// 某日是否有行程（用於月曆小圓點）。
    pub(crate) fn has_mark(&self, day: i64) -> bool {
        usize::try_from(day - self.marks_base)
            .ok()
            .and_then(|index| self.marks.get(index))
            .copied()
            .unwrap_or(false)
    }

    /// 尚未結束的行程（依宿主排序：日期、全天優先、開始時間）。
    pub(crate) fn upcoming(&self, today: i64, minute_now: u16) -> Vec<&EventRow> {
        self.rows
            .iter()
            .filter(|row| row.is_upcoming(today, minute_now))
            .collect()
    }

    /// 全部來源失敗時保留上一次成功的行程，只更新狀態。
    pub(crate) fn merge_failed(&mut self, newer: &Self) {
        self.status = SyncStatus::Failed;
        if newer.tz_minutes.is_some() {
            self.tz_minutes = newer.tz_minutes;
        }
    }
}

/// 帳號連結狀態（只含狀態與提示訊息）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct AccountState {
    google: AccountLink,
    microsoft: AccountLink,
    message: Option<(i64, String)>,
}

/// 宿主回報的一個帳號。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum AccountLink {
    /// 沒有連結
    #[default]
    None,
    /// 已連結
    Connected,
    /// 已連結但授權已失效
    Error,
}

impl AccountLink {
    fn parse(value: &str) -> Self {
        match value {
            "connected" => Self::Connected,
            "error" => Self::Error,
            _ => Self::None,
        }
    }
}

impl AccountState {
    /// 套用 `v1;g=…;m=…[;at=…;msg=…]`；沒有附訊息時保留上一則訊息。
    pub(crate) fn apply(&mut self, wire: &str) {
        let mut fields = wire.trim().split(';');
        if fields.next() != Some("v1") {
            return;
        }
        let mut at = None;
        let mut message = None;
        for field in fields {
            let Some((key, value)) = field.split_once('=') else {
                continue;
            };
            match key {
                // `pending` 是正在登入：連結與否維持上一次的結果
                "g" if value != "pending" => self.google = AccountLink::parse(value),
                "m" if value != "pending" => self.microsoft = AccountLink::parse(value),
                "at" => at = value.parse::<i64>().ok(),
                "msg" => message = Some(value.chars().take(60).collect::<String>()),
                _ => {}
            }
        }
        if let (Some(at), Some(text)) = (at, message) {
            self.message = Some((at, text));
        }
    }

    /// 是否有任何帳號已連結（含授權已失效）。
    pub(crate) fn any_linked(&self) -> bool {
        self.google != AccountLink::None || self.microsoft != AccountLink::None
    }

    /// 是否有帳號的授權已失效。
    pub(crate) fn needs_reconnect(&self) -> bool {
        self.google == AccountLink::Error || self.microsoft == AccountLink::Error
    }

    /// 仍在顯示期限內的狀態訊息。
    pub(crate) fn fresh_message(&self, now_secs: i64) -> Option<&str> {
        self.message
            .as_ref()
            .filter(|(at, text)| {
                !text.is_empty() && (0..MESSAGE_TTL_SECS).contains(&(now_secs - at))
            })
            .map(|(_, text)| text.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIRE: &str = "v1;tz=480;at=1796778000;st=ok;marks=20261201:0000000011;\
ev=20261209|A||i|發薪日|;ev=20261209|1400|1530|g|設計評審|3F / A 會議室;\
ev=20261210|1000||m|牙醫 a=b|診所;ev=20261222|A||i|冬至|";

    fn day(month: u32, dom: u32) -> i64 {
        days_from_civil(2026, month, dom)
    }

    #[test]
    fn parses_wire_fields() {
        let state = EventsState::parse(WIRE).unwrap();
        assert_eq!(state.tz_minutes, Some(480));
        assert_eq!(state.status, SyncStatus::Ok);
        assert!(state.has_mark(day(12, 9)));
        assert!(state.has_mark(day(12, 10)));
        assert!(!state.has_mark(day(12, 8)));
        assert!(!state.has_mark(day(11, 30)));
        assert!(!state.has_mark(day(12, 31)));
        let rows = state.upcoming(day(12, 9), 9 * 60);
        assert_eq!(rows.len(), 4);
        assert_eq!(
            rows[1],
            &EventRow {
                day: day(12, 9),
                start: Some(14 * 60),
                end: Some(15 * 60 + 30),
                source: 'g',
                title: "設計評審".to_string(),
                location: "3F / A 會議室".to_string(),
                link: String::new(),
                press: Press::None,
            }
        );
        assert_eq!(rows[2].title, "牙醫 a=b");
        assert_eq!(rows[2].end, None);
    }

    #[test]
    fn filters_finished_events_and_labels_times() {
        let state = EventsState::parse(WIRE).unwrap();
        let today = day(12, 9);
        // 15:30 整：設計評審已結束，全天行程仍在
        let titles: Vec<&str> = state
            .upcoming(today, 15 * 60 + 30)
            .iter()
            .map(|r| r.title.as_str())
            .collect();
        assert_eq!(titles, vec!["發薪日", "牙醫 a=b", "冬至"]);
        // 隔天 11:00 後：沒有結束時間的行程在開始一小時後隱藏
        assert_eq!(state.upcoming(day(12, 10), 10 * 60 + 59).len(), 2);
        assert_eq!(state.upcoming(day(12, 10), 11 * 60).len(), 1);

        let rows = state.upcoming(today, 0);
        assert_eq!(rows[0].time_label(today), "全天");
        assert_eq!(rows[1].time_label(today), "14:00–15:30");
        assert_eq!(rows[2].time_label(today), "明天 10:00");
        assert_eq!(rows[3].time_label(today), "12/22 週二");
        assert_eq!(rows[2].time_label(day(12, 10)), "10:00");
        // 2x2 精簡標示：只取開始時間
        assert_eq!(rows[0].start_label(today), "全天");
        assert_eq!(rows[1].start_label(today), "14:00");
        assert_eq!(rows[2].start_label(today), "明天 10:00");
        assert_eq!(rows[0].start_label(day(12, 8)), "明天");
        assert_eq!(rows[3].start_label(today), "12/22 週二");
        assert_eq!(rows[0].color(), SemanticColor::Warning);
        assert_eq!(rows[1].color(), SemanticColor::Accent);
        assert_eq!(rows[2].color(), SemanticColor::Success);
    }

    #[test]
    fn fits_and_wraps_text_to_a_width_budget() {
        assert_eq!(fit("設計評審", 1_200), "設計評審");
        assert_eq!(fit("一二三四五六七八九十", 600), "一二三四五…");
        let long = fit("Quarterly Business Review with the Entire Team", 1_200);
        assert!(long.ends_with('…'));
        assert!(text_units(&long) <= 1_200);
        assert!(long.starts_with("Quarterly Business"));
        assert_eq!(fit("", 100), "");
        assert_eq!(fit("長", 0), "…");
        // 中文一字約 1 em；英數較窄
        assert_eq!(text_units("行程"), 200);
        assert!(text_units("ab12") < 300);

        assert_eq!(
            wrap("請在瀏覽器完成 Microsoft 授權", 1_000, 3),
            vec!["請在瀏覽器完成".to_string(), "Microsoft 授權".to_string()]
        );
        assert_eq!(wrap("請在瀏覽器登入 Microsoft", 1_350, 3).len(), 1);
        let capped = wrap(&"長".repeat(40), 1_000, 2);
        assert_eq!(capped.len(), 2);
        assert_eq!(capped[0].chars().count(), 10);
        assert!(capped[1].ends_with('…'));
        assert!(text_units(&capped[1]) <= 1_000);
        assert_eq!(wrap("", 1_000, 2), Vec::<String>::new());
        assert_eq!(wrap("短訊息", 1_000, 1), vec!["短訊息".to_string()]);
    }

    #[test]
    fn rejects_malformed_wire_without_panicking() {
        assert!(EventsState::parse("").is_none());
        assert!(EventsState::parse("v2;st=ok").is_none());
        let state = EventsState::parse(
            "v1;tz=99999;st=??;marks=2026:11;marks=20261301:1;ev=;ev=20261209;ev=20261209|2460||i|x|;\
             ev=2026120a|A||i|x|;ev=20260230|A||i|x|;garbage;=;ev=20261209|A|0900||無來源|",
        )
        .unwrap();
        assert_eq!(state.tz_minutes, None);
        assert_eq!(state.status, SyncStatus::Unknown);
        assert!(!state.has_mark(day(12, 1)));
        let rows = state.upcoming(day(12, 9), 0);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].source, rows[0].end), ('i', None));
    }

    #[test]
    fn caps_rows_marks_and_title_length() {
        let row = format!(";ev=20261209|A||i|{}|", "長".repeat(300));
        let wire = format!(
            "v1;st=ok;marks=20261201:{}{}",
            "1".repeat(500),
            row.repeat(50)
        );
        let state = EventsState::parse(&wire).unwrap();
        let rows = state.upcoming(day(12, 9), 0);
        assert_eq!(rows.len(), MAX_ROWS);
        assert_eq!(rows[0].title.chars().count(), MAX_TITLE_CHARS);
        assert!(state.has_mark(day(12, 1) + 99));
        assert!(!state.has_mark(day(12, 1) + 100));
    }

    #[test]
    fn failed_sync_keeps_previous_rows() {
        let mut state = EventsState::parse(WIRE).unwrap();
        let failed = EventsState::parse("v1;tz=540;st=err;marks=20261201:0").unwrap();
        state.merge_failed(&failed);
        assert_eq!(state.status, SyncStatus::Failed);
        assert_eq!(state.tz_minutes, Some(540));
        assert_eq!(state.upcoming(day(12, 9), 0).len(), 4);
    }

    #[test]
    fn account_state_tracks_errors_and_transient_messages() {
        let mut account = AccountState::default();
        account.apply("v1;g=pending;m=none;at=1000;msg=請在瀏覽器完成 Google 授權");
        assert_eq!(
            account.fresh_message(1_010),
            Some("請在瀏覽器完成 Google 授權")
        );
        // 之後的同步結果不帶訊息：保留上一則直到過期
        account.apply("v1;g=connected;m=error");
        assert_eq!(account.microsoft, AccountLink::Error);
        assert_ne!(account.google, AccountLink::Error);
        assert_eq!(
            account.fresh_message(1_100),
            Some("請在瀏覽器完成 Google 授權")
        );
        assert_eq!(account.fresh_message(1_000 + MESSAGE_TTL_SECS), None);
        assert_eq!(account.fresh_message(900), None);
        account.apply("v2;g=error");
        assert_ne!(account.google, AccountLink::Error);
        account.apply("not a wire");
        assert_eq!(account.microsoft, AccountLink::Error);
    }
}
