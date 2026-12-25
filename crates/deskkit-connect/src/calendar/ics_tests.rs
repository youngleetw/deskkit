//! `ics.rs` 的單元測試。

use super::super::time::{days_from_civil, parse_rfc3339};
use super::*;

/// 測試用本機時區：固定 UTC+8（台北）。
fn taipei(_utc: i64) -> i32 {
    480
}

fn december() -> Window {
    Window {
        start_day: days_from_civil(2026, 12, 1),
        end_day: days_from_civil(2027, 1, 1),
    }
}

fn parse_events(text: &str, window: Window, local: LocalOffset<'_>) -> Vec<CalEvent> {
    parse_calendar(text, window, local).events
}

#[test]
fn reads_the_calendar_name_only_from_the_calendar_itself() {
    let name = |body: &str| {
        let text = format!("BEGIN:VCALENDAR\r\n{body}END:VCALENDAR\r\n");
        parse_calendar(&text, december(), &taipei).name
    };
    assert_eq!(
        name("NAME:標準名稱\r\nX-WR-CALNAME;VALUE=TEXT:工作\\, 會\r\n 議\r\n").as_deref(),
        Some("工作, 會議")
    );
    assert_eq!(
        name("X-WR-CALNAME:\r\nNAME:標準名稱\r\n").as_deref(),
        Some("標準名稱")
    );
    assert_eq!(name("BEGIN:VEVENT\r\nNAME:x\r\nEND:VEVENT\r\n"), None);
}

fn parse(body: &str) -> Vec<CalEvent> {
    let text = format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{body}END:VCALENDAR\r\n");
    parse_events(&text, december(), &taipei)
}

fn utc(text: &str) -> i64 {
    parse_rfc3339(text).unwrap()
}

fn starts(events: &[CalEvent]) -> Vec<i64> {
    events.iter().map(|e| e.start).collect()
}

#[test]
fn unfolds_continuation_lines() {
    let lines = unfold("\u{feff}SUMMARY:Hello\r\n  World\r\n\tAgain\r\n\r\nDTSTART:20261210\n");
    assert_eq!(
        lines,
        vec![
            "SUMMARY:Hello WorldAgain".to_string(),
            "DTSTART:20261210".to_string()
        ]
    );
}

#[test]
fn unescapes_text_values() {
    assert_eq!(
        unescape_text(r"午餐\, 與 A\; B\\C\n第二行\N第三行"),
        "午餐, 與 A; B\\C 第二行 第三行"
    );
    assert_eq!(unescape_text("結尾反斜線\\"), "結尾反斜線");
    assert_eq!(unescape_text(&"長".repeat(500)).chars().count(), 200);
}

#[test]
fn parses_date_time_forms() {
    let date = parse_dt("20261210", None).unwrap();
    assert_eq!((date.day, date.secs), (days_from_civil(2026, 12, 10), None));
    let zulu = parse_dt("20261210T013000Z", Some("Asia/Taipei")).unwrap();
    assert_eq!(zulu.secs, Some(5_400));
    assert_eq!(zulu.zone, Zone::Utc);
    let named = parse_dt("20261210T093000", Some("Asia/Taipei")).unwrap();
    assert_eq!(named.zone, Zone::Named("Asia/Taipei".to_string()));
    assert_eq!(
        parse_dt("20261210T093000", None).unwrap().zone,
        Zone::Floating
    );
    for bad in [
        "",
        "2026121",
        "20261310",
        "20260230",
        "20261210T2500",
        "20261210T250000",
        "20261210X093000",
        "20261210T093000Q",
        "２０２６１２１０",
    ] {
        assert!(parse_dt(bad, None).is_none(), "{bad}");
    }
}

#[test]
fn parses_durations() {
    assert_eq!(parse_duration("P1D"), Some(86_400));
    assert_eq!(parse_duration("PT1H30M"), Some(5_400));
    assert_eq!(parse_duration("P2W"), Some(1_209_600));
    assert_eq!(parse_duration("P1DT2H3M4S"), Some(93_784));
    assert_eq!(parse_duration("+PT15M"), Some(900));
    assert_eq!(parse_duration("-PT15M"), None);
    assert_eq!(parse_duration("PT"), Some(0));
    assert_eq!(parse_duration("P1H"), None);
    assert_eq!(parse_duration("PT1"), None);
    assert_eq!(parse_duration("1D"), None);
}

#[test]
fn parses_all_day_and_utc_events() {
    let events = parse(
        "BEGIN:VEVENT\r\nUID:a\r\nDTSTART;VALUE=DATE:20261225\r\nDTEND;VALUE=DATE:20261227\r\n\
         SUMMARY:聖誕假期\r\nLOCATION:家\\, 客廳\r\nEND:VEVENT\r\n\
         BEGIN:VEVENT\r\nUID:b\r\nDTSTART:20261210T013000Z\r\nDTEND:20261210T023000Z\r\n\
         SUMMARY:站立\r\n 會議\r\nEND:VEVENT\r\n\
         BEGIN:VEVENT\r\nUID:c\r\nDTSTART;VALUE=DATE:20261231\r\nSUMMARY:跨年\r\nEND:VEVENT\r\n",
    );
    assert_eq!(events.len(), 3);
    assert_eq!(
        events[0],
        CalEvent {
            all_day: true,
            start: days_from_civil(2026, 12, 25),
            end: days_from_civil(2026, 12, 27),
            title: "聖誕假期".to_string(),
            location: "家, 客廳".to_string(),
            link: String::new(),
            source: Source::Ics,
        }
    );
    assert!(!events[1].all_day);
    assert_eq!(events[1].start, utc("2026-12-10T01:30:00Z"));
    assert_eq!(events[1].end, utc("2026-12-10T02:30:00Z"));
    assert_eq!(events[1].title, "站立會議");
    // 沒有 DTEND 的全天行程長度為一天
    assert_eq!(events[2].end - events[2].start, 1);
}

#[test]
fn floating_times_use_local_zone() {
    let events = parse(
        "BEGIN:VEVENT\r\nDTSTART:20261210T093000\r\nDURATION:PT45M\r\nSUMMARY:x\r\nEND:VEVENT\r\n",
    );
    assert_eq!(events[0].start, utc("2026-12-10T09:30:00+08:00"));
    assert_eq!(events[0].end - events[0].start, 2_700);
}

#[test]
fn tzid_uses_builtin_offset_without_vtimezone() {
    let events = parse(
        "BEGIN:VEVENT\r\nDTSTART;TZID=Asia/Tokyo:20261210T100000\r\n\
         DTEND;TZID=Asia/Tokyo:20261210T110000\r\nSUMMARY:x\r\nEND:VEVENT\r\n\
         BEGIN:VEVENT\r\nDTSTART;TZID=\"Mars/Olympus:Mons\":20261211T100000\r\nSUMMARY:y\r\nEND:VEVENT\r\n",
    );
    assert_eq!(events[0].start, utc("2026-12-10T10:00:00+09:00"));
    assert_eq!(events[0].end, utc("2026-12-10T11:00:00+09:00"));
    // 未知時區退回本機時區；帶引號且含冒號的參數值不會切錯
    assert_eq!(events[1].start, utc("2026-12-11T10:00:00+08:00"));
}

const NEW_YORK: &str = "BEGIN:VTIMEZONE\r\nTZID:America/New_York\r\n\
BEGIN:DAYLIGHT\r\nTZOFFSETFROM:-0500\r\nTZOFFSETTO:-0400\r\nTZNAME:EDT\r\n\
DTSTART:19700308T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=2SU\r\nEND:DAYLIGHT\r\n\
BEGIN:STANDARD\r\nTZOFFSETFROM:-0400\r\nTZOFFSETTO:-0500\r\nTZNAME:EST\r\n\
DTSTART:19701101T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=1SU\r\nEND:STANDARD\r\n\
END:VTIMEZONE\r\n";

#[test]
fn vtimezone_applies_daylight_saving() {
    let text = format!(
        "BEGIN:VCALENDAR\r\n{NEW_YORK}\
         BEGIN:VEVENT\r\nUID:w\r\nDTSTART;TZID=America/New_York:20260706T090000\r\n\
         DTEND;TZID=America/New_York:20260706T100000\r\nRRULE:FREQ=MONTHLY;INTERVAL=5\r\n\
         SUMMARY:x\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    );
    let window = Window {
        start_day: days_from_civil(2026, 7, 1),
        end_day: days_from_civil(2027, 1, 1),
    };
    let events = parse_events(&text, window, &taipei);
    // 7 月為夏令時間 (-04:00)，12 月為標準時間 (-05:00)；牆上時間維持 09:00
    assert_eq!(
        starts(&events),
        vec![
            utc("2026-07-06T09:00:00-04:00"),
            utc("2026-12-06T09:00:00-05:00")
        ]
    );
    assert!(events.iter().all(|e| e.end - e.start == 3_600));
}

#[test]
fn expands_weekly_rule_with_exdate_and_until() {
    // 2026-12-01 為週二：每週二、四 09:00（台北），12/17 截止，排除 12/08
    let events = parse(
        "BEGIN:VEVENT\r\nUID:r\r\nDTSTART;TZID=Asia/Taipei:20261201T090000\r\n\
         DTEND;TZID=Asia/Taipei:20261201T093000\r\n\
         RRULE:FREQ=WEEKLY;BYDAY=TU,TH;UNTIL=20261217T010000Z\r\n\
         EXDATE;TZID=Asia/Taipei:20261208T090000\r\nSUMMARY:晨會\r\nEND:VEVENT\r\n",
    );
    assert_eq!(
        starts(&events),
        vec![
            utc("2026-12-01T09:00:00+08:00"),
            utc("2026-12-03T09:00:00+08:00"),
            utc("2026-12-10T09:00:00+08:00"),
            utc("2026-12-15T09:00:00+08:00"),
            utc("2026-12-17T09:00:00+08:00"),
        ]
    );
    assert!(events.iter().all(|e| e.end - e.start == 1_800));
}

#[test]
fn until_as_date_and_exdate_lists_apply_to_all_day_rules() {
    let events = parse(
        "BEGIN:VEVENT\r\nUID:d\r\nDTSTART;VALUE=DATE:20261128\r\n\
         RRULE:FREQ=DAILY;INTERVAL=2;UNTIL=20261208\r\n\
         EXDATE;VALUE=DATE:20261202,20261206\r\nSUMMARY:吃藥\r\nEND:VEVENT\r\n",
    );
    assert_eq!(
        starts(&events),
        vec![days_from_civil(2026, 12, 4), days_from_civil(2026, 12, 8)]
    );
}

#[test]
fn count_limits_occurrences_including_past_ones() {
    let events = parse(
        "BEGIN:VEVENT\r\nUID:c\r\nDTSTART;VALUE=DATE:20261125\r\nRRULE:FREQ=WEEKLY;COUNT=3\r\n\
         SUMMARY:x\r\nEND:VEVENT\r\n",
    );
    assert_eq!(
        starts(&events),
        vec![days_from_civil(2026, 12, 2), days_from_civil(2026, 12, 9)]
    );
}

#[test]
fn yearly_rule_from_long_ago_lands_in_window() {
    let events = parse(
        "BEGIN:VEVENT\r\nUID:b\r\nDTSTART;VALUE=DATE:19901220\r\nRRULE:FREQ=YEARLY\r\n\
         SUMMARY:生日\r\nEND:VEVENT\r\n",
    );
    assert_eq!(starts(&events), vec![days_from_civil(2026, 12, 20)]);
}

#[test]
fn recurrence_id_overrides_replace_the_original_instance() {
    let events = parse(
        "BEGIN:VEVENT\r\nUID:o\r\nDTSTART:20261207T010000Z\r\nDTEND:20261207T020000Z\r\n\
         RRULE:FREQ=WEEKLY;COUNT=3\r\nSUMMARY:週會\r\nEND:VEVENT\r\n\
         BEGIN:VEVENT\r\nUID:o\r\nRECURRENCE-ID:20261214T010000Z\r\n\
         DTSTART:20261215T030000Z\r\nDTEND:20261215T040000Z\r\nSUMMARY:週會（改期）\r\nEND:VEVENT\r\n",
    );
    let mut summary: Vec<(i64, &str)> =
        events.iter().map(|e| (e.start, e.title.as_str())).collect();
    summary.sort_unstable();
    assert_eq!(
        summary,
        vec![
            (utc("2026-12-07T01:00:00Z"), "週會"),
            (utc("2026-12-15T03:00:00Z"), "週會（改期）"),
            (utc("2026-12-21T01:00:00Z"), "週會"),
        ]
    );
}

#[test]
fn skips_cancelled_out_of_window_and_alarm_properties() {
    let events = parse(
        "BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20261210\r\nSTATUS:CANCELLED\r\nSUMMARY:取消\r\nEND:VEVENT\r\n\
         BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20250101\r\nSUMMARY:過去\r\nEND:VEVENT\r\n\
         BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20270301\r\nSUMMARY:未來\r\nEND:VEVENT\r\n\
         BEGIN:VEVENT\r\nSUMMARY:沒有開始時間\r\nEND:VEVENT\r\n\
         BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20261212\r\nSUMMARY:保留\r\n\
         BEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:提醒\r\nSUMMARY:鬧鐘標題\r\nEND:VALARM\r\n\
         END:VEVENT\r\n",
    );
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].title, "保留");
}

#[test]
fn multi_day_event_overlapping_window_start_is_kept() {
    let events = parse(
        "BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20261128\r\nDTEND;VALUE=DATE:20261203\r\n\
         SUMMARY:出差\r\nEND:VEVENT\r\n",
    );
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].start, days_from_civil(2026, 11, 28));
}

#[test]
fn unsupported_frequency_falls_back_to_single_event() {
    let events = parse(
        "BEGIN:VEVENT\r\nDTSTART:20261210T010000Z\r\nRRULE:FREQ=HOURLY;COUNT=100\r\n\
         SUMMARY:x\r\nEND:VEVENT\r\n",
    );
    assert_eq!(events.len(), 1);
}

#[test]
fn hostile_input_is_bounded_and_never_panics() {
    // 每日無限重複 + 超寬視窗：輸出受 MAX_EVENTS 限制
    let text = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nDTSTART;VALUE=DATE:19700101\r\n\
                RRULE:FREQ=DAILY\r\nSUMMARY:x\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let wide = Window {
        start_day: 0,
        end_day: 3_000_000,
    };
    assert_eq!(parse_events(text, wide, &taipei).len(), MAX_EVENTS);
    for garbage in [
        "",
        ":",
        "BEGIN:VEVENT",
        "END:VEVENT\r\nEND:VEVENT\r\nEND:VCALENDAR",
        "BEGIN:VEVENT\r\nDTSTART;TZID=\"unterminated:20261210T000000\r\nEND:VEVENT",
        "BEGIN:VEVENT\r\nDTSTART:99999999T999999Z\r\nRRULE:FREQ=DAILY;INTERVAL=0;COUNT=99999999999\r\nEND:VEVENT",
        "BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20261210\r\nRRULE:FREQ=MONTHLY;BYMONTHDAY=31;BYMONTH=2\r\nEND:VEVENT",
        "BEGIN:VTIMEZONE\r\nBEGIN:STANDARD\r\nTZOFFSETTO:+9999\r\nEND:STANDARD\r\nEND:VTIMEZONE",
        "\u{feff}\r\n \r\n\t\r\n;;;:::\r\n=\r\n",
    ] {
        let _ = parse_events(garbage, december(), &taipei);
    }
    let nested = "BEGIN:X\r\n".repeat(10_000);
    assert_eq!(parse_events(&nested, december(), &taipei), Vec::new());
}

#[test]
fn detects_calendar_payloads() {
    assert!(looks_like_calendar(
        "\u{feff}BEGIN:VCALENDAR\r\nVERSION:2.0"
    ));
    assert!(looks_like_calendar("\r\nbegin:vcalendar\r\n"));
    assert!(!looks_like_calendar("<!doctype html><title>登入</title>"));
    assert!(!looks_like_calendar(""));
    assert!(!looks_like_calendar("登入登入登入登入登入登入"));
}

/// BEGIN 超過 16 層棧深上限時，整個元件應被忽略（含副作用），對應的 END 也不彈棧；
/// 否則外層事件會被超標的嵌套事件覆寫而遺失（W6 評審）。
#[test]
fn over_cap_nesting_does_not_corrupt_outer_event() {
    use std::fmt::Write;
    let mut body = String::from("BEGIN:VEVENT\r\nDTSTART:20261210T090000Z\r\nSUMMARY:first\r\n");
    // VCALENDAR(1) + VEVENT(2) + 14 層 FILLER = 16 層正好滿；之後的 BEGIN 皆超標。
    for i in 0..14 {
        let _ = write!(body, "BEGIN:FILLER{i}\r\n");
    }
    body.push_str("BEGIN:VTIMEZONE\r\nTZID:Asia/Taipei\r\nEND:VTIMEZONE\r\n");
    body.push_str("BEGIN:VEVENT\r\nDTSTART:20261211T090000Z\r\nSUMMARY:second\r\nEND:VEVENT\r\n");
    for i in (0..14).rev() {
        let _ = write!(body, "END:FILLER{i}\r\n");
    }
    body.push_str("END:VEVENT\r\n");
    let events = parse(&body);
    let titles: Vec<&str> = events.iter().map(|e| e.title.as_str()).collect();
    assert_eq!(titles, ["first"]);
}
