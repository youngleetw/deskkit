//! Google Calendar API v3 與 Microsoft Graph 的唯讀行程查詢（已展開的實例）。
#![forbid(unsafe_code)]

use serde_json::Value;

use super::time::{format_rfc3339_utc, parse_iso_date, parse_rfc3339};
use super::{CalEvent, Source};
use crate::http::{self, HttpRequest, percent_encode};

const GOOGLE_HOST: &str = "www.googleapis.com";
const GRAPH_HOST: &str = "graph.microsoft.com";
/// 單一帳號最多查詢的 Google 日曆數。
const MAX_GOOGLE_CALENDARS: usize = 8;
/// 單一查詢最多追隨的分頁數。
const MAX_PAGES: usize = 3;
/// 單一帳號保留的行程上限。
const MAX_EVENTS: usize = 1_000;

/// 網址不能截短：太長的整個不要（見 `safe_link`）。
fn link_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn text_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(200)
        .collect()
}

fn authorized_get(
    host: &str,
    path: &str,
    token: &str,
    extra: &[(&str, &str)],
) -> Result<String, String> {
    let bearer = format!("Bearer {token}");
    let mut headers = vec![
        ("Authorization", bearer.as_str()),
        ("Accept", "application/json"),
    ];
    headers.extend_from_slice(extra);
    let mut request = HttpRequest::get(host, path);
    request.headers = &headers;
    request.max_body_bytes = 4 * 1024 * 1024;
    // 連線錯誤訊息可能帶有主機名稱，這裡一律換成不含請求內容的固定訊息。
    let response = http::send(&request).map_err(|_| "連線失敗".to_string())?;
    if (200..300).contains(&response.status) {
        Ok(response.body)
    } else {
        Err(format!("HTTP {}", response.status))
    }
}

/// 解析 Google `calendarList` 回應，挑出已勾選顯示或主要的日曆 ID。
pub(super) fn parse_google_calendar_ids(body: &str) -> Vec<String> {
    let Ok(json) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    json.get("items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| {
                    let flag = |key: &str| item.get(key).and_then(Value::as_bool).unwrap_or(false);
                    flag("selected") || flag("primary")
                })
                .filter_map(|item| item.get("id").and_then(Value::as_str))
                .filter(|id| !id.is_empty() && id.len() <= 256)
                .map(str::to_string)
                .take(MAX_GOOGLE_CALENDARS)
                .collect()
        })
        .unwrap_or_default()
}

fn google_event(item: &Value) -> Option<CalEvent> {
    if item.get("status").and_then(Value::as_str) == Some("cancelled") {
        return None;
    }
    let start = item.get("start")?;
    let end = item.get("end").unwrap_or(start);
    let date = |value: &Value| {
        value
            .get("date")
            .and_then(Value::as_str)
            .and_then(parse_iso_date)
    };
    let instant = |value: &Value| {
        value
            .get("dateTime")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339)
    };
    let (all_day, start_at, end_at) = if let Some(day) = date(start) {
        (true, day, date(end).unwrap_or(day + 1).max(day + 1))
    } else {
        let at = instant(start)?;
        (false, at, instant(end).unwrap_or(at).max(at))
    };
    Some(CalEvent {
        all_day,
        start: start_at,
        end: end_at,
        title: text_field(item, "summary"),
        location: text_field(item, "location"),
        link: link_field(item, "htmlLink"),
        source: Source::Google,
    })
}

/// 解析 Google `events.list` 回應，回傳（行程, 下一頁權杖）。
pub(super) fn parse_google_events(body: &str) -> Option<(Vec<CalEvent>, Option<String>)> {
    let json: Value = serde_json::from_str(body).ok()?;
    let events = json
        .get("items")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(google_event).collect())
        .unwrap_or_default();
    let next = json
        .get("nextPageToken")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_string);
    Some((events, next))
}

/// 組出 Google `events.list` 查詢路徑（展開重複行程、依開始時間排序）。
pub(super) fn google_events_path(
    calendar_id: &str,
    from_utc: i64,
    to_utc: i64,
    page_token: Option<&str>,
) -> String {
    let mut path = format!(
        "/calendar/v3/calendars/{}/events?singleEvents=true&orderBy=startTime&maxResults=250\
         &timeMin={}&timeMax={}&fields={}",
        percent_encode(calendar_id),
        percent_encode(&format_rfc3339_utc(from_utc)),
        percent_encode(&format_rfc3339_utc(to_utc)),
        percent_encode("items(status,summary,location,htmlLink,start,end),nextPageToken"),
    );
    if let Some(token) = page_token {
        path.push_str("&pageToken=");
        path.push_str(&percent_encode(token));
    }
    path
}

/// 抓取 Google 帳號中已勾選日曆在時間範圍內的行程。
pub(crate) fn fetch_google(
    token: &str,
    from_utc: i64,
    to_utc: i64,
) -> Result<Vec<CalEvent>, String> {
    let list_path = format!(
        "/calendar/v3/users/me/calendarList?minAccessRole=reader&maxResults=100&fields={}",
        percent_encode("items(id,selected,primary)")
    );
    let mut calendar_ids = match authorized_get(GOOGLE_HOST, &list_path, token, &[]) {
        Ok(body) => parse_google_calendar_ids(&body),
        Err(err) => {
            // 清單抓取失敗只影響涵蓋範圍（降級為只同步主要行事曆），且不計入 attempted/failed；
            // 不記錄的話使用者無從得知其他行事曆的行程遺漏。
            tracing::warn!(%err, "Google 行事曆清單取得失敗，僅同步主要行事曆");
            Vec::new()
        }
    };
    if calendar_ids.is_empty() {
        calendar_ids.push("primary".to_string());
    }
    let mut events = Vec::new();
    let mut first_error = None;
    for (index, calendar_id) in calendar_ids.iter().enumerate() {
        let mut page_token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let path = google_events_path(calendar_id, from_utc, to_utc, page_token.as_deref());
            let parsed = authorized_get(GOOGLE_HOST, &path, token, &[]).and_then(|body| {
                parse_google_events(&body).ok_or_else(|| "回應格式錯誤".to_string())
            });
            match parsed {
                Ok((mut page, next)) => {
                    events.append(&mut page);
                    page_token = next;
                }
                Err(err) => {
                    // 主要日曆（第一個）失敗才視為整體失敗；其餘日曆略過。
                    if index == 0 {
                        first_error = Some(err);
                    }
                    page_token = None;
                }
            }
            if page_token.is_none() || events.len() >= MAX_EVENTS {
                break;
            }
        }
    }
    match first_error {
        Some(err) if events.is_empty() => Err(err),
        _ => {
            events.truncate(MAX_EVENTS);
            Ok(events)
        }
    }
}

fn graph_event(item: &Value) -> Option<CalEvent> {
    if item.get("isCancelled").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let instant = |key: &str| {
        item.get(key)?
            .get("dateTime")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339)
    };
    let start = instant("start")?;
    let end = instant("end").unwrap_or(start).max(start);
    let all_day = item
        .get("isAllDay")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let location = item
        .get("location")
        .map(|loc| text_field(loc, "displayName"))
        .unwrap_or_default();
    let (start, end) = if all_day {
        // 全天行程是「行事曆時區的午夜」；換成 UTC 後可能偏移數小時，故四捨五入到最近的日期
        // （時區偏移在 ±12 小時內皆正確），結束日不含。
        let day = (start + 43_200).div_euclid(86_400);
        (day, (end + 43_200).div_euclid(86_400).max(day + 1))
    } else {
        (start, end)
    };
    Some(CalEvent {
        all_day,
        start,
        end,
        title: text_field(item, "subject"),
        location,
        link: link_field(item, "webLink"),
        source: Source::Microsoft,
    })
}

/// 解析 Microsoft Graph `calendarView` 回應，回傳（行程, 下一頁路徑）。
///
/// 下一頁連結只在主機為 `graph.microsoft.com` 時採用，避免把權杖送往其他主機。
pub(super) fn parse_graph_events(body: &str) -> Option<(Vec<CalEvent>, Option<String>)> {
    let json: Value = serde_json::from_str(body).ok()?;
    let events = json
        .get("value")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(graph_event).collect())
        .unwrap_or_default();
    let next = json
        .get("@odata.nextLink")
        .and_then(Value::as_str)
        .and_then(|link| link.strip_prefix("https://graph.microsoft.com/"))
        .filter(|rest| !rest.contains(['\r', '\n', ' ']))
        .map(|rest| format!("/{rest}"));
    Some((events, next))
}

/// 組出 Microsoft Graph `calendarView` 查詢路徑（預設行事曆、已展開重複行程）。
pub(super) fn graph_events_path(from_utc: i64, to_utc: i64) -> String {
    format!(
        "/v1.0/me/calendarView?startDateTime={}&endDateTime={}\
         &$select=subject,start,end,isAllDay,isCancelled,location,webLink&$orderby=start/dateTime&$top=200",
        percent_encode(&format_rfc3339_utc(from_utc)),
        percent_encode(&format_rfc3339_utc(to_utc)),
    )
}

/// 抓取 Microsoft 帳號預設行事曆在時間範圍內的行程。
pub(crate) fn fetch_microsoft(
    token: &str,
    from_utc: i64,
    to_utc: i64,
) -> Result<Vec<CalEvent>, String> {
    let mut events = Vec::new();
    let mut path = Some(graph_events_path(from_utc, to_utc));
    for page in 0..MAX_PAGES {
        let Some(current) = path.take() else {
            break;
        };
        let prefer = [("Prefer", "outlook.timezone=\"UTC\"")];
        let parsed = authorized_get(GRAPH_HOST, &current, token, &prefer)
            .and_then(|body| parse_graph_events(&body).ok_or_else(|| "回應格式錯誤".to_string()));
        match parsed {
            Ok((mut items, next)) => {
                events.append(&mut items);
                path = next;
            }
            Err(err) if page == 0 => return Err(err),
            Err(_) => break,
        }
        if events.len() >= MAX_EVENTS {
            break;
        }
    }
    events.truncate(MAX_EVENTS);
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_google_events_and_paging() {
        let body = r#"{
          "nextPageToken": "tok+2",
          "items": [
            {"status":"confirmed","summary":"站立會議","location":"3F 會議室",
             "start":{"dateTime":"2026-12-10T09:30:00+08:00"},
             "end":{"dateTime":"2026-12-10T10:00:00+08:00"}},
            {"status":"cancelled","summary":"已取消",
             "start":{"dateTime":"2026-12-10T11:00:00+08:00"},
             "end":{"dateTime":"2026-12-10T12:00:00+08:00"}},
            {"summary":"出差","start":{"date":"2026-12-11"},"end":{"date":"2026-12-13"}},
            {"summary":"缺少時間"},
            {"start":{"dateTime":"not-a-date"}}
          ]
        }"#;
        let (events, next) = parse_google_events(body).unwrap();
        assert_eq!(next.as_deref(), Some("tok+2"));
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].title, "站立會議");
        assert_eq!(events[0].location, "3F 會議室");
        assert!(!events[0].all_day);
        assert_eq!(
            events[0].start,
            parse_rfc3339("2026-12-10T01:30:00Z").unwrap()
        );
        assert_eq!(events[0].end - events[0].start, 1_800);
        assert_eq!(events[0].source, Source::Google);
        assert!(events[1].all_day);
        assert_eq!(events[1].start, parse_iso_date("2026-12-11").unwrap());
        assert_eq!(events[1].end - events[1].start, 2);
        assert!(parse_google_events("<html>登入</html>").is_none());
        assert_eq!(parse_google_events("{}").unwrap().0.len(), 0);
    }

    #[test]
    fn parses_google_calendar_list() {
        let body = r#"{"items":[
            {"id":"me@example.com","primary":true},
            {"id":"zh-tw.taiwan#holiday@group.v.calendar.google.com","selected":true},
            {"id":"hidden@example.com","selected":false},
            {"selected":true}
        ]}"#;
        assert_eq!(
            parse_google_calendar_ids(body),
            vec![
                "me@example.com".to_string(),
                "zh-tw.taiwan#holiday@group.v.calendar.google.com".to_string()
            ]
        );
        assert_eq!(parse_google_calendar_ids("oops"), Vec::<String>::new());
    }

    #[test]
    fn builds_google_events_path() {
        let path = google_events_path("a b#c@x.com", 1_796_778_000, 1_796_864_400, Some("p/1"));
        assert_eq!(
            path,
            "/calendar/v3/calendars/a%20b%23c%40x.com/events?singleEvents=true&orderBy=startTime\
             &maxResults=250&timeMin=2026-12-09T01%3A00%3A00Z&timeMax=2026-12-10T01%3A00%3A00Z\
             &fields=items%28status%2Csummary%2Clocation%2ChtmlLink%2Cstart%2Cend%29%2CnextPageToken\
             &pageToken=p%2F1"
        );
    }

    #[test]
    fn parses_graph_events_and_next_link() {
        let body = r#"{
          "@odata.nextLink": "https://graph.microsoft.com/v1.0/me/calendarView?$skip=200",
          "value": [
            {"subject":"季度檢討","isAllDay":false,"isCancelled":false,
             "start":{"dateTime":"2026-12-10T06:00:00.0000000","timeZone":"UTC"},
             "end":{"dateTime":"2026-12-10T07:30:00.0000000","timeZone":"UTC"},
             "location":{"displayName":"Teams"}},
            {"subject":"年假","isAllDay":true,
             "start":{"dateTime":"2026-12-24T00:00:00.0000000","timeZone":"UTC"},
             "end":{"dateTime":"2026-12-26T00:00:00.0000000","timeZone":"UTC"}},
            {"subject":"取消的會議","isCancelled":true,
             "start":{"dateTime":"2026-12-10T08:00:00.0000000","timeZone":"UTC"},
             "end":{"dateTime":"2026-12-10T09:00:00.0000000","timeZone":"UTC"}}
          ]
        }"#;
        let (events, next) = parse_graph_events(body).unwrap();
        assert_eq!(next.as_deref(), Some("/v1.0/me/calendarView?$skip=200"));
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].title, "季度檢討");
        assert_eq!(events[0].location, "Teams");
        assert_eq!(events[0].end - events[0].start, 5_400);
        assert_eq!(events[0].source, Source::Microsoft);
        assert!(events[1].all_day);
        assert_eq!(events[1].start, parse_iso_date("2026-12-24").unwrap());
        assert_eq!(events[1].end, parse_iso_date("2026-12-26").unwrap());
    }

    #[test]
    fn graph_all_day_events_round_to_calendar_date() {
        // 行事曆時區為 UTC+8 時，12/24 全天行程換成 UTC 會是前一天 16:00
        let body = r#"{"value":[{"subject":"年假","isAllDay":true,
             "start":{"dateTime":"2026-12-23T16:00:00.0000000","timeZone":"UTC"},
             "end":{"dateTime":"2026-12-24T16:00:00.0000000","timeZone":"UTC"}}]}"#;
        let (events, _) = parse_graph_events(body).unwrap();
        assert_eq!(events[0].start, parse_iso_date("2026-12-24").unwrap());
        assert_eq!(events[0].end, parse_iso_date("2026-12-25").unwrap());
    }

    #[test]
    fn graph_next_link_to_foreign_host_is_dropped() {
        let body = r#"{"value":[],"@odata.nextLink":"https://evil.example/v1.0/me/calendarView"}"#;
        assert_eq!(parse_graph_events(body).unwrap().1, None);
        let lookalike =
            r#"{"value":[],"@odata.nextLink":"https://graph.microsoft.com.evil.example/x"}"#;
        assert_eq!(parse_graph_events(lookalike).unwrap().1, None);
    }

    #[test]
    fn builds_graph_path() {
        assert_eq!(
            graph_events_path(1_796_778_000, 1_796_864_400),
            "/v1.0/me/calendarView?startDateTime=2026-12-09T01%3A00%3A00Z\
             &endDateTime=2026-12-10T01%3A00%3A00Z\
             &$select=subject,start,end,isAllDay,isCancelled,location,webLink&$orderby=start/dateTime&$top=200"
        );
    }
}
