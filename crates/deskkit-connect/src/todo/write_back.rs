//! 把一筆待辦修改存回 Google 工作或 Microsoft To Do。
//!
//! 每次都先讀取項目目前的內容：要改的欄位和使用者看到的不同，就不送出，交給使用者決定；相同才以
//! `PATCH` 只送改過的欄位，備註、提醒、重複規則與清單都不在請求裡。`If-Match` 帶剛讀到的 `ETag`，
//! 讀取與寫入之間又有人修改時服務會拒絕。
//!
//! - Google 只記日期，忽略時間部分；API 不提供重複規則，無法得知項目是否重複。
//! - Microsoft 的到期日是「某個時區的某一天」：送出當天零時與這台電腦的時區名稱，不換算成 UTC，
//!   否則服務會記成 UTC 的前一天。改重複工作的到期日對重複規則的影響沒有官方說明，因此不送出。
#![forbid(unsafe_code)]

use super::outbox::{Edit, Fields, Outcome};
use super::{
    GOOGLE_TASKS_HOST, GRAPH_HOST, MAX_BODY_BYTES, full_title, google_due, microsoft_due,
    split_handle, valid_pct_part,
};
use crate::calendar::oauth::Provider;
use crate::calendar::time::{civil_from_days, parse_iso_date};
use crate::http::{self, HttpRequest};
use crate::local_time;

/// 讀取之後又被改過時，最多重新讀取幾次。
const MAX_ROUNDS: usize = 3;

/// 服務的回應。
pub(super) struct Reply {
    pub(super) status: u32,
    pub(super) body: String,
    /// `Retry-After` 的原文
    pub(super) retry_after: Option<String>,
}

/// 送出請求；連線失敗時為 `None`。測試改為連到本機的替身伺服器。
pub(super) type Transport<'a> = &'a dyn Fn(&HttpRequest<'_>) -> Option<Reply>;

/// 以 `WinHTTP` 送出。
pub(super) fn over_https(request: &HttpRequest<'_>) -> Option<Reply> {
    let reply = http::send_bytes(request).ok()?;
    Some(Reply {
        status: reply.status,
        body: String::from_utf8_lossy(&reply.body).into_owned(),
        retry_after: reply.retry_after,
    })
}

/// 這台電腦的時區。
#[derive(Clone, Copy)]
pub(super) struct Zone<'a> {
    /// Windows 的時區名稱；不知道時以 UTC 送出
    pub(super) name: Option<&'a str>,
    /// 某個 UNIX 毫秒的時差（分鐘）
    pub(super) offset: &'a dyn Fn(u64) -> Option<i32>,
}

/// 服務上的項目。
struct Remote {
    fields: Fields,
    etag: Option<String>,
    repeats: bool,
    deleted: bool,
}

fn parse(provider: Provider, body: &str, zone: Zone<'_>) -> Option<Remote> {
    let item: serde_json::Value = serde_json::from_str(body).ok()?;
    item.get("id")?.as_str()?;
    let microsoft = provider == Provider::MicrosoftTodo;
    let etag = item.get(if microsoft { "@odata.etag" } else { "etag" });
    Some(Remote {
        fields: Fields {
            title: full_title(&item),
            due: if microsoft {
                microsoft_due(&item, zone.offset)
            } else {
                google_due(&item)
            },
        },
        etag: etag.and_then(|v| v.as_str()).map(str::to_string),
        repeats: super::repeats(&item),
        deleted: item.get("deleted").and_then(serde_json::Value::as_bool) == Some(true),
    })
}

/// 沒有成功的狀態碼代表什麼；`writing` 為是否在送出修改。
fn failure(reply: &Reply, writing: bool) -> Outcome {
    let retry_after = reply
        .retry_after
        .as_deref()
        .and_then(|text| text.trim().parse::<i64>().ok())
        .filter(|secs| *secs > 0);
    match reply.status {
        404 | 410 => Outcome::Gone,
        400 | 413 | 422 if writing => Outcome::Refused,
        _ => Outcome::Failed { retry_after },
    }
}

/// 存一筆修改；權杖與內容不會出現在回傳值以外的地方。
pub(super) fn save(
    provider: Provider,
    edit: &Edit,
    token: &str,
    transport: Transport<'_>,
    zone: Zone<'_>,
) -> Outcome {
    let (host, base) = match provider {
        Provider::MicrosoftTodo => (GRAPH_HOST, "/v1.0/me/todo/lists"),
        _ => (GOOGLE_TASKS_HOST, "/tasks/v1/lists"),
    };
    let parts = split_handle(&edit.handle)
        .filter(|(list, task)| valid_pct_part(list) && valid_pct_part(task));
    let Some((list, task)) = parts else {
        return Outcome::Gone;
    };
    let path = format!("{base}/{list}/tasks/{task}");
    let bearer = format!("Bearer {token}");
    let offline = Outcome::Failed { retry_after: None };
    let mut refused_tag: Option<String> = None;
    for _ in 0..MAX_ROUNDS {
        let headers = [
            ("Authorization", bearer.as_str()),
            ("Accept", "application/json"),
        ];
        let mut read = HttpRequest::get(host, &path);
        read.headers = &headers;
        read.max_body_bytes = MAX_BODY_BYTES;
        let Some(reply) = transport(&read) else {
            return offline;
        };
        if !(200..300).contains(&reply.status) {
            return failure(&reply, false);
        }
        let Some(remote) = parse(provider, &reply.body, zone) else {
            return offline;
        };
        if remote.deleted {
            return Outcome::Gone;
        }
        // 服務上已經是使用者要的內容（例如上次其實存成功了）就不必再送
        let title = edit.title_changed() && remote.fields.title != edit.mine.title;
        let due = edit.due_changed() && remote.fields.due != edit.mine.due;
        if (title && remote.fields.title != edit.base.title)
            || (due && remote.fields.due != edit.base.due)
        {
            return Outcome::Conflict(remote.fields);
        }
        if !title && !due {
            return Outcome::Saved(remote.fields);
        }
        if due && remote.repeats {
            return Outcome::Repeats;
        }
        let Some(body) = changes(provider, &edit.mine, (title, due), zone) else {
            return Outcome::Refused;
        };
        let mut headers = vec![
            ("Authorization", bearer.as_str()),
            ("Content-Type", "application/json"),
            ("Accept", "application/json"),
        ];
        // 標頭不可含換行：不合格的 ETag 不使用
        let etag = remote
            .etag
            .as_deref()
            .filter(|tag| tag.bytes().all(|b| b.is_ascii_graphic() || b == b' '))
            // 服務拒絕了這個 ETag，重新讀取卻沒有變：它不能用來比對，內容則剛確認過相同
            .filter(|tag| refused_tag.as_deref() != Some(*tag));
        headers.extend(etag.map(|tag| ("If-Match", tag)));
        let write = HttpRequest {
            method: "PATCH",
            host,
            path: &path,
            headers: &headers,
            body: Some(body.as_bytes()),
            max_body_bytes: MAX_BODY_BYTES,
            cancel: None,
        };
        let Some(reply) = transport(&write) else {
            return offline;
        };
        match reply.status {
            // 讀取之後又被改過：重新比對
            409 | 412 => refused_tag = remote.etag,
            200..300 => {
                let wanted = Fields {
                    title: if title { &edit.mine } else { &remote.fields }
                        .title
                        .clone(),
                    due: if due { &edit.mine } else { &remote.fields }.due.clone(),
                };
                return match parse(provider, &reply.body, zone) {
                    // 服務記成別的日期：讓使用者看到，不當成已存好
                    Some(saved) if due && saved.fields.due != wanted.due => {
                        Outcome::Conflict(saved.fields)
                    }
                    Some(saved) => Outcome::Saved(saved.fields),
                    None => Outcome::Saved(wanted),
                };
            }
            _ => return failure(&reply, true),
        }
    }
    offline
}

/// 只含要改的欄位（標題、到期日）的內容；日期不合法時回傳 `None`。
fn changes(
    provider: Provider,
    mine: &Fields,
    (title, due): (bool, bool),
    zone: Zone<'_>,
) -> Option<String> {
    let mut changes = serde_json::Map::new();
    if title {
        changes.insert("title".to_string(), mine.title.as_str().into());
    }
    if due {
        let (key, value) = due_field(provider, mine.due.as_deref(), zone)?;
        changes.insert(key.to_string(), value);
    }
    Some(serde_json::Value::Object(changes).to_string())
}

/// 到期日的欄位名稱與內容；`None` 清除到期日。日期不合法時回傳 `None`。
fn due_field(
    provider: Provider,
    due: Option<&str>,
    zone: Zone<'_>,
) -> Option<(&'static str, serde_json::Value)> {
    let microsoft = provider == Provider::MicrosoftTodo;
    let key = if microsoft { "dueDateTime" } else { "due" };
    let Some(due) = due else {
        return Some((key, serde_json::Value::Null));
    };
    let day = parse_day(due)?;
    let (y, m, d) = civil_from_days(day);
    let date = format!("{y:04}-{m:02}-{d:02}");
    let value = if microsoft {
        let (minute, name) = match zone.name {
            Some(name) => (first_minute(day, zone.offset), name),
            None => (0, "UTC"),
        };
        serde_json::json!({
            "dateTime": format!("{date}T{:02}:{:02}:00.0000000", minute / 60, minute % 60),
            "timeZone": name,
        })
    } else {
        format!("{date}T00:00:00.000Z").into()
    };
    Some((key, value))
}

/// `YYYYMMDD` 換算成天數。
pub(super) fn parse_day(text: &str) -> Option<i64> {
    if text.len() != 8 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (year, rest) = text.split_at(4);
    let (month, day) = rest.split_at(2);
    parse_iso_date(&format!("{year}-{month}-{day}"))
}

/// 這一天從幾點幾分（分鐘）開始：有些地方的日光節約時間從午夜開始，那天沒有零時。
fn first_minute(day: i64, offset: &dyn Fn(u64) -> Option<i32>) -> i64 {
    let offset_at = |secs: i64| offset(u64::try_from(secs).ok()?.checked_mul(1_000)?);
    let exists = |minute: i64| {
        let local = day * 86_400 + minute * 60;
        [-86_400, 86_400].into_iter().any(|near| {
            offset_at(local + near)
                .is_some_and(|minutes| offset_at(local - i64::from(minutes) * 60) == Some(minutes))
        })
    };
    (0..=4)
        .map(|half| half * 30)
        .find(|m| exists(*m))
        .unwrap_or(0)
}

/// 這台電腦的時區名稱與時差。
pub(super) fn with_local_zone<T>(run: impl FnOnce(Zone<'_>) -> T) -> T {
    let name = local_time::zone_name();
    run(Zone {
        name: name.as_deref(),
        offset: &local_time::offset_at,
    })
}

#[cfg(test)]
#[path = "write_back_tests.rs"]
mod tests;
