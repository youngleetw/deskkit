//! iCalendar（RFC 5545）訂閱內容解析：行摺疊、`VEVENT`、`VTIMEZONE`、基本 `RRULE` 與 `EXDATE`。
//!
//! 支援範圍：`DTSTART`/`DTEND`/`DURATION`（`VALUE=DATE` 全天、UTC `Z`、`TZID=`、浮動時間）、
//! `SUMMARY`、`LOCATION`、`STATUS:CANCELLED`、`RECURRENCE-ID` 覆寫，以及
//! `FREQ=DAILY/WEEKLY/MONTHLY/YEARLY` 搭配 `INTERVAL/COUNT/UNTIL/BYDAY/BYMONTHDAY/BYMONTH/BYSETPOS/WKST`。
//! 不支援 `RDATE`、`BYWEEKNO`、`BYYEARDAY`、`BYHOUR` 等與次日以下的頻率（該規則視為單次行程）。
#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};

use super::rrule::{Rule, expand, nth_weekday_of_month, parse_rule};
use super::time::{checked_day, civil_from_days};
use super::{CalEvent, Source};

/// 把 UTC 時刻（UNIX 秒）換算成本機 UTC 偏移（分鐘）的函式。
pub(crate) type LocalOffset<'a> = &'a dyn Fn(i64) -> i32;

/// 單一訂閱最多產生的行程筆數。
const MAX_EVENTS: usize = 2_000;
/// 單一文字欄位保留的最大字元數（清洗與截斷在線路層再做一次）。
const MAX_TEXT_CHARS: usize = 200;

/// 展開行程的日期視窗（本機 epoch 天數，`end_day` 不含）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Window {
    /// 視窗第一天
    pub start_day: i64,
    /// 視窗結束日（不含）
    pub end_day: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Zone {
    Utc,
    Floating,
    Named(String),
}

/// 一個 iCalendar 日期或日期時間值（牆上時間 + 時區種類）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DtValue {
    pub(super) day: i64,
    /// `None` 表示 `VALUE=DATE`（全天）。
    pub(super) secs: Option<i64>,
    zone: Zone,
}

#[derive(Debug, Clone, Copy)]
struct Observance {
    offset_min: i32,
    start_day: i64,
    start_secs: i64,
    /// 每年規則：`(月, 第幾個, 星期)`。
    yearly: Option<(u32, i8, u32)>,
}

#[derive(Debug, Default)]
struct TzDb {
    zones: HashMap<String, Vec<Observance>>,
}

impl TzDb {
    /// 以 `VTIMEZONE` 定義計算某牆上時間的 UTC 偏移（分鐘）；未定義時退回內建固定偏移表。
    fn offset_minutes(&self, tzid: &str, day: i64, secs: i64) -> Option<i32> {
        let Some(observances) = self.zones.get(tzid).filter(|list| !list.is_empty()) else {
            return fixed_zone_offset(tzid);
        };
        let wall = day * 86_400 + secs;
        let (year, _, _) = civil_from_days(day);
        let mut best: Option<(i64, i32)> = None;
        for ob in observances {
            let first = ob.start_day * 86_400 + ob.start_secs;
            let onset = match ob.yearly {
                None => Some(first),
                Some((month, nth, wd)) => [year, year - 1]
                    .into_iter()
                    .filter_map(|y| nth_weekday_of_month(y, month, nth, wd))
                    .map(|d| d * 86_400 + ob.start_secs)
                    .find(|t| *t <= wall && *t >= first),
            };
            if let Some(t) = onset.filter(|t| *t <= wall) {
                if best.is_none_or(|(prev, _)| t > prev) {
                    best = Some((t, ob.offset_min));
                }
            }
        }
        best.map(|(_, off)| off).or_else(|| {
            observances
                .iter()
                .min_by_key(|ob| (ob.start_day, ob.start_secs))
                .map(|ob| ob.offset_min)
        })
    }
}

/// 未附 `VTIMEZONE` 時使用的常見時區「標準時間」固定偏移（分鐘；不含日光節約）。
fn fixed_zone_offset(tzid: &str) -> Option<i32> {
    let minutes = match tzid {
        "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" | "Europe/London" | "Europe/Lisbon"
        | "Europe/Dublin" => 0,
        "Asia/Taipei" | "Asia/Shanghai" | "Asia/Hong_Kong" | "Asia/Macau" | "Asia/Singapore"
        | "Asia/Kuala_Lumpur" | "Asia/Manila" | "Australia/Perth" => 480,
        "Asia/Tokyo" | "Asia/Seoul" => 540,
        "Asia/Bangkok" | "Asia/Ho_Chi_Minh" | "Asia/Jakarta" => 420,
        "Asia/Kolkata" | "Asia/Calcutta" => 330,
        "Asia/Dubai" => 240,
        "Europe/Paris" | "Europe/Berlin" | "Europe/Madrid" | "Europe/Rome" | "Europe/Amsterdam"
        | "Europe/Brussels" | "Europe/Vienna" | "Europe/Zurich" | "Europe/Stockholm"
        | "Europe/Oslo" | "Europe/Copenhagen" | "Europe/Prague" | "Europe/Warsaw" => 60,
        "Europe/Helsinki" | "Europe/Athens" | "Europe/Kyiv" | "Europe/Kiev" => 120,
        "Europe/Istanbul" | "Europe/Moscow" => 180,
        "America/New_York" | "America/Toronto" => -300,
        "America/Chicago" | "America/Mexico_City" => -360,
        "America/Denver" | "America/Phoenix" => -420,
        "America/Los_Angeles" | "America/Vancouver" => -480,
        "America/Sao_Paulo" => -180,
        "Pacific/Honolulu" => -600,
        "Australia/Sydney" | "Australia/Melbourne" | "Australia/Brisbane" => 600,
        "Pacific/Auckland" => 720,
        _ => return None,
    };
    Some(minutes)
}

struct Resolver<'a> {
    tz: &'a TzDb,
    local: LocalOffset<'a>,
}

impl Resolver<'_> {
    fn floating_to_utc(&self, wall: i64) -> i64 {
        let guess = wall - i64::from((self.local)(wall)) * 60;
        wall - i64::from((self.local)(guess)) * 60
    }

    /// 把牆上日期時間換成 UNIX 秒（全天值以當日 00:00 計）。
    fn to_utc(&self, day: i64, secs: i64, zone: &Zone) -> i64 {
        let wall = day * 86_400 + secs;
        match zone {
            Zone::Utc => wall,
            Zone::Floating => self.floating_to_utc(wall),
            Zone::Named(tzid) => match self.tz.offset_minutes(tzid, day, secs) {
                Some(off) => wall - i64::from(off) * 60,
                None => self.floating_to_utc(wall),
            },
        }
    }
}

/// 一行已拆解的內容行（名稱大寫、參數鍵大寫）。
struct Prop<'a> {
    name: String,
    params: Vec<(String, &'a str)>,
    value: &'a str,
}

impl Prop<'_> {
    fn param(&self, key: &str) -> Option<&str> {
        self.params.iter().find(|(k, _)| k == key).map(|(_, v)| *v)
    }
}

/// 還原 RFC 5545 行摺疊（續行以單一空白或 Tab 開頭）。
pub(super) fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.trim_start_matches('\u{feff}').split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = line.strip_prefix([' ', '\t']) {
            if let Some(last) = lines.last_mut() {
                last.push_str(rest);
                continue;
            }
        }
        if !line.is_empty() {
            lines.push(line.to_string());
        }
    }
    lines
}

/// 在引號之外以分隔字元切開字串。
fn split_unquoted(text: &str, sep: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut in_quotes = false;
    let mut start = 0;
    for (idx, ch) in text.char_indices() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch == sep && !in_quotes {
            parts.push(&text[start..idx]);
            start = idx + ch.len_utf8();
        }
    }
    parts.push(&text[start..]);
    parts
}

fn parse_line(line: &str) -> Option<Prop<'_>> {
    let mut in_quotes = false;
    let mut colon = None;
    for (idx, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ':' if !in_quotes => {
                colon = Some(idx);
                break;
            }
            _ => {}
        }
    }
    let colon = colon?;
    let head = &line[..colon];
    let value = &line[colon + 1..];
    let mut pieces = split_unquoted(head, ';').into_iter();
    let name = pieces.next()?.trim().to_ascii_uppercase();
    if name.is_empty() {
        return None;
    }
    let params = pieces
        .filter_map(|piece| piece.split_once('='))
        .map(|(k, v)| (k.trim().to_ascii_uppercase(), v.trim().trim_matches('"')))
        .collect();
    Some(Prop {
        name,
        params,
        value,
    })
}

/// 還原 `TEXT` 值的跳脫字元；換行一律轉成空白（卡面為單行顯示）。
pub(super) fn unescape_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len().min(MAX_TEXT_CHARS * 4));
    let mut chars = value.chars();
    let mut count = 0;
    while let Some(ch) = chars.next() {
        if count >= MAX_TEXT_CHARS {
            break;
        }
        let resolved = if ch == '\\' {
            match chars.next() {
                Some('n' | 'N') => ' ',
                Some(other) => other,
                None => break,
            }
        } else {
            ch
        };
        out.push(resolved);
        count += 1;
    }
    out.trim().to_string()
}

fn two_digits(text: &str, at: usize) -> Option<i64> {
    let part = text.get(at..at + 2)?;
    if !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

/// 解析 `YYYYMMDD` 或 `YYYYMMDDTHHMMSS[Z]`。
pub(super) fn parse_dt(value: &str, tzid: Option<&str>) -> Option<DtValue> {
    let v = value.trim();
    if !v.is_ascii() || v.len() < 8 {
        return None;
    }
    let year = two_digits(v, 0)? * 100 + two_digits(v, 2)?;
    let month = u32::try_from(two_digits(v, 4)?).ok()?;
    let dom = u32::try_from(two_digits(v, 6)?).ok()?;
    let day = checked_day(year, month, dom)?;
    if v.len() == 8 {
        return Some(DtValue {
            day,
            secs: None,
            zone: Zone::Floating,
        });
    }
    if v.as_bytes().get(8) != Some(&b'T') || !(v.len() == 15 || v.len() == 16) {
        return None;
    }
    let (hour, minute, second) = (two_digits(v, 9)?, two_digits(v, 11)?, two_digits(v, 13)?);
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let zone = match (v.as_bytes().get(15), tzid) {
        (Some(b'Z' | b'z'), _) => Zone::Utc,
        (Some(_), _) => return None,
        (None, Some(id)) if !id.is_empty() => Zone::Named(id.to_string()),
        (None, _) => Zone::Floating,
    };
    Some(DtValue {
        day,
        secs: Some(hour * 3_600 + minute * 60 + second.min(59)),
        zone,
    })
}

/// 解析 `DURATION`（如 `P1D`、`PT1H30M`、`P2W`）為秒數；負值或格式錯誤回傳 `None`。
pub(super) fn parse_duration(value: &str) -> Option<i64> {
    let v = value.trim().trim_start_matches('+');
    let body = v.strip_prefix('P')?;
    let mut total: i64 = 0;
    let mut number: Option<i64> = None;
    let mut in_time = false;
    for ch in body.chars() {
        if let Some(digit) = ch.to_digit(10) {
            let next = number
                .unwrap_or(0)
                .checked_mul(10)?
                .checked_add(i64::from(digit))?;
            number = Some(next);
            continue;
        }
        let unit = match (ch, in_time) {
            ('T', false) if number.is_none() => {
                in_time = true;
                continue;
            }
            ('W', false) => 604_800,
            ('D', false) => 86_400,
            ('H', true) => 3_600,
            ('M', true) => 60,
            ('S', true) => 1,
            _ => return None,
        };
        total = total.checked_add(number.take()?.checked_mul(unit)?)?;
    }
    number.is_none().then_some(total)
}

/// 解析 `TZOFFSETTO`（`+0800`、`-0500`、`+053000`）為分鐘。
fn parse_utc_offset(value: &str) -> Option<i32> {
    let v = value.trim();
    let sign = match v.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    if !v.is_ascii() || v.len() < 5 {
        return None;
    }
    let hours = i32::try_from(two_digits(v, 1)?).ok()?;
    let minutes = i32::try_from(two_digits(v, 3)?).ok()?;
    (hours <= 14 && minutes <= 59).then_some(sign * (hours * 60 + minutes))
}

#[derive(Debug, Default)]
struct RawEvent {
    uid: String,
    start: Option<DtValue>,
    end: Option<DtValue>,
    duration: Option<i64>,
    summary: String,
    location: String,
    /// 行程的網頁
    link: String,
    rule: Option<Rule>,
    exdates: Vec<DtValue>,
    recurrence_id: Option<DtValue>,
    cancelled: bool,
}

impl RawEvent {
    fn apply(&mut self, prop: &Prop<'_>) {
        let tzid = prop.param("TZID");
        match prop.name.as_str() {
            "UID" => self.uid = prop.value.trim().chars().take(MAX_TEXT_CHARS).collect(),
            "DTSTART" => self.start = parse_dt(prop.value, tzid),
            "DTEND" => self.end = parse_dt(prop.value, tzid),
            "DURATION" => self.duration = parse_duration(prop.value),
            "SUMMARY" => self.summary = unescape_text(prop.value),
            "LOCATION" => self.location = unescape_text(prop.value),
            // URI 值不跳脫
            "URL" => self.link = prop.value.trim().to_string(),
            "RRULE" => self.rule = parse_rule(prop.value),
            "EXDATE" => {
                if self.exdates.len() < 2_000 {
                    self.exdates.extend(
                        prop.value
                            .split(',')
                            .filter_map(|item| parse_dt(item, tzid)),
                    );
                }
            }
            "RECURRENCE-ID" => self.recurrence_id = parse_dt(prop.value, tzid),
            "STATUS" => self.cancelled = prop.value.trim().eq_ignore_ascii_case("CANCELLED"),
            _ => {}
        }
    }
}

#[derive(Debug, Default)]
struct RawObservance {
    start: Option<DtValue>,
    offset_min: Option<i32>,
    rule: Option<Rule>,
}

impl RawObservance {
    fn finish(self) -> Option<Observance> {
        let start = self.start?;
        let yearly = self.rule.as_ref().and_then(|rule| {
            let month = rule.by_month.first().copied()?;
            let (nth, wd) = rule.by_day.first().copied().filter(|(nth, _)| *nth != 0)?;
            Some((month, nth, wd))
        });
        Some(Observance {
            offset_min: self.offset_min?,
            start_day: start.day,
            start_secs: start.secs.unwrap_or(0),
            yearly,
        })
    }
}

#[derive(Default)]
struct Document {
    tz: TzDb,
    /// `X-WR-CALNAME`（多數服務使用）與 `NAME`（RFC 7986）
    calname: Option<String>,
    name: Option<String>,
    events: Vec<RawEvent>,
}

/// 把展開後的內容行分派到 `VEVENT` / `VTIMEZONE` 元件。
fn read_document(text: &str) -> Document {
    let mut doc = Document::default();
    let mut stack: Vec<String> = Vec::new();
    let mut event: Option<RawEvent> = None;
    let mut tz_name: Option<String> = None;
    let mut tz_obs: Vec<Observance> = Vec::new();
    let mut observance: Option<RawObservance> = None;
    let mut skipped = 0usize;
    for line in unfold(text) {
        let Some(prop) = parse_line(&line) else {
            continue;
        };
        let top = stack.last().map_or("", String::as_str);
        match (prop.name.as_str(), top) {
            ("BEGIN", _) => {
                let kind = prop.value.trim().to_ascii_uppercase();
                if stack.len() >= 16 {
                    // 超過棧深上限：整個元件（含副作用）忽略，僅記錄其 END 需跳過彈棧，
                    // 保持棧與實際結構對齊，避免外層事件被超標嵌套事件覆寫。
                    skipped += 1;
                } else {
                    match kind.as_str() {
                        "VEVENT" => event = Some(RawEvent::default()),
                        "VTIMEZONE" => {
                            tz_name = None;
                            tz_obs.clear();
                        }
                        "STANDARD" | "DAYLIGHT" if top == "VTIMEZONE" => {
                            observance = Some(RawObservance::default());
                        }
                        _ => {}
                    }
                    stack.push(kind);
                }
            }
            ("END", _) => {
                // 對應的 BEGIN 超過棧深上限而未入棧時，其 END 也不彈棧。
                if skipped > 0 {
                    skipped -= 1;
                } else {
                    match stack.pop().as_deref() {
                        Some("VEVENT") => {
                            if let Some(done) = event.take() {
                                if doc.events.len() < 50_000 {
                                    doc.events.push(done);
                                }
                            }
                        }
                        Some("STANDARD" | "DAYLIGHT") => {
                            tz_obs.extend(observance.take().and_then(RawObservance::finish));
                        }
                        Some("VTIMEZONE") => {
                            if let Some(name) = tz_name.take() {
                                doc.tz.zones.insert(name, std::mem::take(&mut tz_obs));
                            }
                        }
                        _ => {}
                    }
                }
            }
            (_, "VEVENT") => {
                if let Some(current) = event.as_mut() {
                    current.apply(&prop);
                }
            }
            ("X-WR-CALNAME", "VCALENDAR") if doc.calname.is_none() => {
                doc.calname = Some(unescape_text(prop.value)).filter(|n| !n.is_empty());
            }
            ("NAME", "VCALENDAR") if doc.name.is_none() => {
                doc.name = Some(unescape_text(prop.value)).filter(|n| !n.is_empty());
            }
            ("TZID", "VTIMEZONE") => tz_name = Some(prop.value.trim().to_string()),
            (name, "STANDARD" | "DAYLIGHT") => {
                if let Some(current) = observance.as_mut() {
                    match name {
                        "DTSTART" => current.start = parse_dt(prop.value, None),
                        "TZOFFSETTO" => current.offset_min = parse_utc_offset(prop.value),
                        "RRULE" => current.rule = parse_rule(prop.value),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    doc
}

/// 排除比對用的鍵：全天以日期、計時行程以 UTC 秒。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum InstantKey {
    Day(i64),
    Utc(i64),
}

fn instant_key(value: &DtValue, resolver: &Resolver<'_>) -> InstantKey {
    match value.secs {
        None => InstantKey::Day(value.day),
        Some(secs) => InstantKey::Utc(resolver.to_utc(value.day, secs, &value.zone)),
    }
}

struct Expansion<'a> {
    resolver: &'a Resolver<'a>,
    window: Window,
    overrides: &'a HashSet<(String, InstantKey)>,
}

impl Expansion<'_> {
    /// 展開單一 `VEVENT` 的所有落在視窗內的實例。
    fn expand_event(&self, raw: &RawEvent, out: &mut Vec<CalEvent>) {
        let Some(start) = raw.start.as_ref() else {
            return;
        };
        if raw.cancelled {
            return;
        }
        let resolver = self.resolver;
        let start_secs = start.secs;
        let start_utc = resolver.to_utc(start.day, start_secs.unwrap_or(0), &start.zone);
        // 全天行程長度以「天」計，計時行程以「秒」計。
        let length = match (start_secs, raw.end.as_ref(), raw.duration) {
            (None, Some(end), _) => (end.day - start.day).max(1),
            (None, None, Some(secs)) => ((secs + 86_399) / 86_400).max(1),
            (None, None, None) => 1,
            (Some(_), Some(end), _) => {
                (resolver.to_utc(end.day, end.secs.unwrap_or(0), &end.zone) - start_utc).max(0)
            }
            (Some(_), None, Some(secs)) => secs.max(0),
            (Some(_), None, None) => 0,
        };
        let span_days = if start_secs.is_some() {
            length / 86_400 + 1
        } else {
            length
        };
        let excluded: HashSet<InstantKey> = raw
            .exdates
            .iter()
            .map(|value| instant_key(value, resolver))
            .collect();
        let until = raw.rule.as_ref().and_then(|rule| rule.until.as_ref());
        let until_key = until.map(|value| instant_key(value, resolver));
        let recurring = raw.recurrence_id.is_none();
        let mut visit = |day: i64| -> bool {
            let key = match start_secs {
                None => InstantKey::Day(day),
                Some(secs) => InstantKey::Utc(resolver.to_utc(day, secs, &start.zone)),
            };
            let past_until = match (until_key, key) {
                (Some(InstantKey::Day(limit)), _) => day > limit,
                (Some(InstantKey::Utc(limit)), InstantKey::Utc(at)) => at > limit,
                (Some(InstantKey::Utc(limit)), InstantKey::Day(d)) => d * 86_400 > limit,
                (None, _) => false,
            };
            if past_until || out.len() >= MAX_EVENTS {
                return false;
            }
            let skipped = excluded.contains(&key)
                || excluded.contains(&InstantKey::Day(day))
                || (recurring && self.overrides.contains(&(raw.uid.clone(), key)));
            if !skipped {
                self.push_instance(raw, key, length, out);
            }
            true
        };
        match raw.rule.as_ref().filter(|_| recurring) {
            Some(rule) => expand(
                rule,
                start.day,
                self.window.start_day - span_days - 1,
                self.window.end_day + 1,
                &mut visit,
            ),
            None => {
                visit(start.day);
            }
        }
    }

    fn push_instance(&self, raw: &RawEvent, key: InstantKey, length: i64, out: &mut Vec<CalEvent>) {
        let (all_day, start, in_window) = match key {
            InstantKey::Day(day) => (
                true,
                day,
                day < self.window.end_day && day + length > self.window.start_day,
            ),
            InstantKey::Utc(at) => (
                false,
                at,
                at < (self.window.end_day + 1) * 86_400
                    && at + length >= (self.window.start_day - 1) * 86_400,
            ),
        };
        if in_window {
            out.push(CalEvent {
                all_day,
                start,
                end: start + length,
                title: raw.summary.clone(),
                location: raw.location.clone(),
                link: raw.link.clone(),
                source: Source::Ics,
            });
        }
    }
}

/// 一份行事曆。
#[derive(Debug, Default)]
pub(crate) struct Calendar {
    /// 行事曆自己的名稱（未清洗）
    pub name: Option<String>,
    /// 視窗內的行程
    pub events: Vec<CalEvent>,
}

/// 解析 ICS 文字並展開落在 `window`（前後各放寬一天）內的行程。
///
/// 全天行程的 `start`/`end` 為 epoch 天數（`end` 不含）；計時行程為 UNIX 秒。
pub(crate) fn parse_calendar(text: &str, window: Window, local: LocalOffset<'_>) -> Calendar {
    let doc = read_document(text);
    let resolver = Resolver { tz: &doc.tz, local };
    let overrides: HashSet<(String, InstantKey)> = doc
        .events
        .iter()
        .filter_map(|raw| {
            let id = raw.recurrence_id.as_ref()?;
            Some((raw.uid.clone(), instant_key(id, &resolver)))
        })
        .collect();
    let expansion = Expansion {
        resolver: &resolver,
        window,
        overrides: &overrides,
    };
    let mut out = Vec::new();
    for raw in &doc.events {
        if out.len() >= MAX_EVENTS {
            break;
        }
        expansion.expand_event(raw, &mut out);
    }
    Calendar {
        name: doc.calname.or(doc.name),
        events: out,
    }
}

/// 粗略判斷內容是否為 iCalendar（避免把登入頁 HTML 當成空行事曆）。
pub(crate) fn looks_like_calendar(text: &str) -> bool {
    text.trim_start_matches('\u{feff}')
        .trim_start()
        .get(..15)
        .is_some_and(|head| head.eq_ignore_ascii_case("BEGIN:VCALENDAR"))
}

#[cfg(test)]
#[path = "ics_tests.rs"]
mod tests;
