//! 以本機迴路上的替身伺服器驗證存回帳號的流程；內容都是編造的，不連線真正的服務。

use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};

use serde_json::{Value, json};

use super::super::outbox::{self, Choice, Outbox, Stage};
use super::super::{Job, LiveUpdate, build_state_wire, parse_edit, pending_wire};
use super::*;
use crate::secret_store;

const GOOGLE: Provider = Provider::GoogleTasks;
const MICROSOFT: Provider = Provider::MicrosoftTodo;
const HANDLE: &str = "list%201|task-1";

/// 替身伺服器收到的一個請求。
#[derive(Clone, Debug)]
struct Seen {
    method: String,
    path: String,
    if_match: Option<String>,
    token: String,
    body: Value,
}

struct State {
    item: Value,
    version: u32,
    seen: Vec<Seen>,
    /// 依序先回應這些狀態碼（含 `Retry-After`），用完才正常回應
    failures: Vec<(u32, Option<u32>)>,
    /// 下一次讀取之後，別人把這些欄位改掉
    race: Option<Value>,
    /// 服務換算請求中時區的時差（分鐘）
    offset: i64,
}

/// 只聽 127.0.0.1 的替身服務。
struct Service {
    port: u16,
    state: Arc<Mutex<State>>,
}

fn etag(version: u32) -> String {
    format!("W/\"v{version}\"")
}

impl State {
    fn change(&mut self, fields: &Value) {
        for (key, value) in fields.as_object().unwrap() {
            // 與 Graph 相同：時間部分捨去，記成該時區當天零時的 UTC 時刻
            let value = match value.get("dateTime") {
                Some(text) => {
                    let day = parse_iso_date(&text.as_str().unwrap()[..10]).unwrap();
                    let utc = value["timeZone"] == "UTC";
                    let at = day * 86_400 - if utc { 0 } else { self.offset * 60 };
                    let text = crate::calendar::time::format_rfc3339_utc(at);
                    json!({
                        "dateTime": format!("{}.0000000", text.trim_end_matches('Z')),
                        "timeZone": "UTC",
                    })
                }
                None => value.clone(),
            };
            if value.is_null() {
                self.item.as_object_mut().unwrap().remove(key);
            } else {
                self.item[key] = value;
            }
        }
        self.version += 1;
    }

    fn answer(&mut self, seen: Seen) -> (u32, Option<u32>, String) {
        let method = seen.method.clone();
        let if_match = seen.if_match.clone();
        let body = seen.body.clone();
        self.seen.push(seen);
        if !self.failures.is_empty() {
            let (status, wait) = self.failures.remove(0);
            return (status, wait, "{}".to_string());
        }
        if method == "PATCH" {
            if if_match.is_some_and(|tag| tag != etag(self.version)) {
                return (412, None, "{}".to_string());
            }
            self.change(&body);
        }
        let mut item = self.item.clone();
        for key in ["etag", "@odata.etag"] {
            item[key] = etag(self.version).into();
        }
        if method == "GET" {
            if let Some(change) = self.race.take() {
                self.change(&change);
            }
        }
        (200, None, item.to_string())
    }
}

fn read_http(stream: &mut TcpStream) -> (String, String) {
    let mut data = Vec::new();
    let mut chunk = [0_u8; 4_096];
    loop {
        let text = String::from_utf8_lossy(&data).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = header(head, "content-length").map_or(0, |v| v.parse().unwrap());
            if body.len() >= length {
                return (head.to_string(), body.to_string());
            }
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return (text, String::new()),
            Ok(n) => data.extend_from_slice(&chunk[..n]),
        }
    }
}

fn header(head: &str, name: &str) -> Option<String> {
    head.lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim().to_string())
}

impl Service {
    fn start(item: Value) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(State {
            item,
            version: 1,
            seen: Vec::new(),
            failures: Vec::new(),
            race: None,
            offset: 480,
        }));
        let shared = Arc::clone(&state);
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let (head, body) = read_http(&mut stream);
                let mut first = head.lines().next().unwrap_or("").split(' ');
                let seen = Seen {
                    method: first.next().unwrap_or("").to_string(),
                    path: first.next().unwrap_or("").to_string(),
                    if_match: header(&head, "if-match"),
                    token: header(&head, "authorization").unwrap_or_default(),
                    body: serde_json::from_str(&body).unwrap_or(Value::Null),
                };
                let (status, wait, body) = shared.lock().unwrap().answer(seen);
                let wait = wait.map_or(String::new(), |s| format!("Retry-After: {s}\r\n"));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\n{wait}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Self { port, state }
    }

    fn google() -> Self {
        Self::start(json!({
            "id": "task-1", "title": "買牛奶", "status": "needsAction",
            "notes": "兩瓶", "due": "2026-12-25T00:00:00.000Z",
        }))
    }

    fn microsoft() -> Self {
        Self::start(json!({
            "id": "task-1", "title": "買牛奶", "status": "notStarted",
            "body": { "content": "兩瓶" }, "isReminderOn": true,
            "reminderDateTime": { "dateTime": "2026-12-25T01:00:00.0000000", "timeZone": "UTC" },
            "dueDateTime": { "dateTime": "2026-12-24T16:00:00.0000000", "timeZone": "UTC" },
        }))
    }

    fn send(&self, request: &HttpRequest<'_>) -> Option<Reply> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).ok()?;
        let body = request.body.unwrap_or(&[]);
        let mut head = format!("{} {} HTTP/1.1\r\n", request.method, request.path);
        for (key, value) in request.headers {
            let _ = write!(head, "{key}: {value}\r\n");
        }
        let _ = write!(head, "Content-Length: {}\r\n\r\n", body.len());
        stream.write_all(head.as_bytes()).ok()?;
        stream.write_all(body).ok()?;
        let (head, body) = read_http(&mut stream);
        Some(Reply {
            status: head.split(' ').nth(1)?.parse().ok()?,
            body,
            retry_after: header(&head, "retry-after"),
        })
    }

    fn with<T>(&self, run: impl FnOnce(&mut State) -> T) -> T {
        run(&mut self.state.lock().unwrap())
    }

    fn patches(&self) -> Vec<Value> {
        self.with(|s| {
            let sent = s.seen.iter().filter(|r| r.method == "PATCH");
            sent.map(|r| r.body.clone()).collect()
        })
    }
}

fn fields(title: &str, due: Option<&str>) -> Fields {
    Fields {
        title: title.to_string(),
        due: due.map(str::to_string),
    }
}

fn milk() -> Fields {
    fields("買牛奶", Some("20261225"))
}

fn edit(mine: Fields) -> Edit {
    Edit {
        handle: HANDLE.to_string(),
        done: false,
        base: milk(),
        mine,
        stage: Stage::Waiting,
        attempts: 0,
        next_at: 0,
        not_before: 0,
    }
}

const TAIPEI: Zone<'static> = Zone {
    name: Some("Taipei Standard Time"),
    offset: &|_| Some(480),
};

fn run(service: &Service, provider: Provider, mine: Fields) -> Outcome {
    let send = |request: &HttpRequest<'_>| service.send(request);
    save(provider, &edit(mine), "at-1", &send, TAIPEI)
}

/// 只送改過的欄位：備註、提醒、完成狀態與清單都不在請求裡。
#[test]
fn only_the_changed_fields_are_sent() {
    let service = Service::google();
    let renamed = fields("買豆漿 ;~%", Some("20261225"));
    assert_eq!(
        run(&service, GOOGLE, renamed.clone()),
        Outcome::Saved(renamed)
    );
    assert_eq!(service.patches(), [json!({ "title": "買豆漿 ;~%" })]);
    service.with(|s| {
        assert_eq!(s.seen[1].path, "/tasks/v1/lists/list%201/tasks/task-1");
        assert_eq!(s.seen[1].if_match, Some(etag(1)));
        assert_eq!(s.seen[1].token, "Bearer at-1");
        assert_eq!(s.item["notes"], "兩瓶");
    });

    let service = Service::google();
    let moved = fields("買牛奶", Some("20270102"));
    assert_eq!(run(&service, GOOGLE, moved.clone()), Outcome::Saved(moved));
    assert_eq!(
        service.patches(),
        [json!({ "due": "2027-01-02T00:00:00.000Z" })]
    );

    let service = Service::microsoft();
    let moved = fields("買牛奶", Some("20270102"));
    assert_eq!(
        run(&service, MICROSOFT, moved.clone()),
        Outcome::Saved(moved)
    );
    assert_eq!(
        service.patches(),
        [json!({ "dueDateTime": {
            "dateTime": "2027-01-02T00:00:00.0000000", "timeZone": "Taipei Standard Time"
        } })]
    );
    service.with(|s| {
        assert_eq!(s.seen[1].path, "/v1.0/me/todo/lists/list%201/tasks/task-1");
        assert_eq!(s.item["isReminderOn"], true);
        assert_eq!(
            s.item["reminderDateTime"]["dateTime"],
            "2026-12-25T01:00:00.0000000"
        );
    });

    // 清除到期日
    for (service, provider, key) in [
        (Service::google(), GOOGLE, "due"),
        (Service::microsoft(), MICROSOFT, "dueDateTime"),
    ] {
        let cleared = fields("買牛奶", None);
        assert_eq!(
            run(&service, provider, cleared.clone()),
            Outcome::Saved(cleared)
        );
        assert_eq!(service.patches(), [json!({ key: null })]);
    }
}

/// 選的那一天就是服務記下的那一天，不論電腦在哪個時區，換到別的時區讀回來也一樣。
#[test]
fn the_chosen_day_is_kept_in_every_time_zone() {
    for offset in (-720..=840).step_by(15) {
        for day in ["20270101", "20280229"] {
            let here = move |_| Some(offset);
            let zone = Zone {
                name: Some("Somewhere Standard Time"),
                offset: &here,
            };
            for (service, provider) in [
                (Service::google(), GOOGLE),
                (Service::microsoft(), MICROSOFT),
            ] {
                service.with(|s| {
                    s.offset = i64::from(offset);
                    // 原本的到期日也是在這個時區設定的
                    s.change(&json!({ "dueDateTime": {
                        "dateTime": "2026-12-25T00:00:00", "timeZone": "here"
                    } }));
                });
                let wanted = fields("買牛奶", Some(day));
                let send = |request: &HttpRequest<'_>| service.send(request);
                assert_eq!(
                    save(provider, &edit(wanted.clone()), "at", &send, zone),
                    Outcome::Saved(wanted),
                    "{provider:?} {offset} {day}"
                );
                let item = service.with(|s| s.item.clone());
                if provider == GOOGLE {
                    assert_eq!(google_due(&item).as_deref(), Some(day));
                    continue;
                }
                // 以設定時的時區來看，就是當天零時
                let at = item["dueDateTime"]["dateTime"].as_str().unwrap()[..19].to_string();
                let at = crate::calendar::time::parse_rfc3339(&at).unwrap();
                assert_eq!(
                    at + i64::from(offset) * 60,
                    parse_day(day).unwrap() * 86_400
                );
                // 別的時區的電腦：UTC 10 到 12 點無法分辨（UTC+12 到 +14、UTC-10 到 -12）
                if (-600..720).contains(&offset) && offset != -600 {
                    for there in [-660, -480, 0, 330, 480, 780, 840] {
                        assert_eq!(
                            microsoft_due(&item, |_| Some(there)).as_deref(),
                            Some(day),
                            "{offset} → {there}"
                        );
                    }
                }
            }
        }
    }
}

/// 日光節約時間從午夜開始的地方，那天從凌晨一點開始。
#[test]
fn a_day_without_midnight_starts_at_its_first_minute() {
    // 2027-09-05 04:00 UTC：UTC-4 變成 UTC-3，當地 00:00 直接跳到 01:00
    let change =
        u64::try_from(parse_day("20270905").unwrap() * 86_400 + 4 * 3_600).unwrap() * 1_000;
    let offset = move |ms: u64| Some(if ms >= change { -180 } else { -240 });
    let minute = |day: &str| first_minute(parse_day(day).unwrap(), &offset);
    assert_eq!(minute("20270904"), 0);
    assert_eq!(minute("20270905"), 60);
    assert_eq!(minute("20270906"), 0);
    let zone = Zone {
        name: Some("Pacific SA Standard Time"),
        offset: &offset,
    };
    let (_, value) = due_field(MICROSOFT, Some("20270905"), zone).unwrap();
    assert_eq!(value["dateTime"], "2027-09-05T01:00:00.0000000");
    // 不知道時區名稱：UTC 零時，讀回來仍是同一天
    let zone = Zone { name: None, ..zone };
    let (key, value) = due_field(MICROSOFT, Some("20270905"), zone).unwrap();
    let item = json!({ key: value });
    assert_eq!(microsoft_due(&item, offset).as_deref(), Some("20270905"));
}

/// 要改的欄位在服務上也被改過：不送出，交給使用者決定。
#[test]
fn a_change_made_elsewhere_is_never_overwritten() {
    for (service, provider) in [
        (Service::google(), GOOGLE),
        (Service::microsoft(), MICROSOFT),
    ] {
        service.with(|s| s.change(&json!({ "title": "買優格" })));
        assert_eq!(
            run(&service, provider, fields("買豆漿", Some("20261225"))),
            Outcome::Conflict(fields("買優格", Some("20261225")))
        );
        assert_eq!(service.patches(), Vec::<Value>::new());
        // 只改日期：不影響別人改的標題
        assert_eq!(
            run(&service, provider, fields("買牛奶", Some("20261230"))),
            Outcome::Saved(fields("買優格", Some("20261230")))
        );
        assert_eq!(service.with(|s| s.item["title"].clone()), "買優格");
    }
    // 讀取與寫入之間被改掉：服務以 ETag 拒絕，重新比對後才發現
    let service = Service::google();
    service.with(|s| s.race = Some(json!({ "title": "買優格" })));
    assert_eq!(
        run(&service, GOOGLE, fields("買豆漿", Some("20261225"))),
        Outcome::Conflict(fields("買優格", Some("20261225")))
    );
    assert_eq!(service.with(|s| s.item["title"].clone()), "買優格");
    // 同一瞬間改的是別的欄位：重新送出，兩邊都留下
    let service = Service::google();
    service.with(|s| s.race = Some(json!({ "notes": "三瓶" })));
    let renamed = fields("買豆漿", Some("20261225"));
    assert_eq!(
        run(&service, GOOGLE, renamed.clone()),
        Outcome::Saved(renamed)
    );
    assert_eq!(service.with(|s| s.item["notes"].clone()), "三瓶");
}

#[test]
fn items_removed_on_the_service_are_reported() {
    let renamed = || fields("買豆漿", Some("20261225"));
    let service = Service::google();
    service.with(|s| s.change(&json!({ "deleted": true })));
    assert_eq!(run(&service, GOOGLE, renamed()), Outcome::Gone);
    for status in [404, 410] {
        let service = Service::microsoft();
        service.with(|s| s.failures = vec![(status, None)]);
        assert_eq!(run(&service, MICROSOFT, renamed()), Outcome::Gone);
        assert_eq!(service.patches(), Vec::<Value>::new());
    }
}

/// 重複的工作：不改日期（官方沒有說明對重複規則的影響），文字照常可以改。
#[test]
fn repeating_tasks_keep_their_dates_and_rule() {
    let rule = json!({ "pattern": { "type": "weekly", "interval": 1 },
        "range": { "type": "noEnd", "startDate": "2026-12-25" } });
    let service = Service::microsoft();
    service.with(|s| s.item["recurrence"] = rule.clone());
    for due in [Some("20261226"), None] {
        assert_eq!(
            run(&service, MICROSOFT, fields("買牛奶", due)),
            Outcome::Repeats
        );
    }
    assert_eq!(service.patches(), Vec::<Value>::new());
    let renamed = fields("買豆漿", Some("20261225"));
    assert_eq!(
        run(&service, MICROSOFT, renamed.clone()),
        Outcome::Saved(renamed)
    );
    assert_eq!(service.with(|s| s.item["recurrence"].clone()), rule);
}

#[test]
fn failures_are_told_apart() {
    let service = Service::google();
    let mine = || fields("買豆漿", Some("20261225"));
    let after = |failures: &[(u32, Option<u32>)]| {
        service.with(|s| s.failures = failures.to_vec());
        run(&service, GOOGLE, mine())
    };
    let failed = |retry_after| Outcome::Failed { retry_after };
    assert_eq!(after(&[(429, Some(120))]), failed(Some(120)));
    for status in [401, 403, 500, 503] {
        assert_eq!(after(&[(status, None)]), failed(None), "{status}");
    }
    let offline = save(GOOGLE, &edit(mine()), "at", &|_| None, TAIPEI);
    assert_eq!(offline, failed(None));
    // 讀得到、寫入被拒絕
    let refuse_write = |request: &HttpRequest<'_>| {
        let mut reply = service.send(request)?;
        if request.method == "PATCH" {
            reply.status = 400;
        }
        Some(reply)
    };
    assert_eq!(
        save(GOOGLE, &edit(mine()), "at", &refuse_write, TAIPEI),
        Outcome::Refused
    );
    // 上次其實已經存好、只是沒收到回應：不必再送一次
    let sent = service.patches().len();
    assert_eq!(run(&service, GOOGLE, mine()), Outcome::Saved(mine()));
    assert_eq!(service.patches().len(), sent);
}

// ---- 保存、重試與帳號 ----

struct Desk {
    dir: PathBuf,
    job: Job,
    rx: mpsc::Receiver<LiveUpdate>,
    outbox: Outbox,
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const WIDGET: &str = "com.example.todo";

/// 一個已連結 Google 的小工具；權杖是假的。
fn desk(tag: &str) -> Desk {
    let dir = std::env::temp_dir().join(format!("deskkit-todo-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    outbox::restart(&dir);
    secret_store::save(&dir, &GOOGLE.secret_name(WIDGET).unwrap(), "fake").unwrap();
    let (tx, rx) = mpsc::channel();
    Desk {
        outbox: Outbox::new(&dir, WIDGET, GOOGLE).unwrap(),
        job: Job {
            widget_id: WIDGET.to_string(),
            target: WIDGET.to_string(),
            data_dir: dir.clone(),
            config: std::collections::BTreeMap::new(),
            tx,
        },
        rx,
        dir,
    }
}

impl Desk {
    fn send(&self, service: &Service) {
        self.job.save_edits(
            GOOGLE,
            &|| Ok("at-1".to_string()),
            &|request| service.send(request),
            TAIPEI,
        );
    }

    fn put(&self, mine: Fields) {
        self.outbox.put(HANDLE, false, milk(), mine);
        self.outbox.flush();
    }

    fn wire(&self) -> String {
        pending_wire(WIDGET, &self.dir).unwrap_or_default()
    }

    fn file(&self) -> PathBuf {
        self.dir
            .join("secrets")
            .join("todo-edits-google--com_dexample_dtodo.bin")
    }
}

/// 存不成功的修改留著、加密保存、重新啟動後仍在，之後的同步依間隔重試，成功後刪除檔案。
#[test]
fn unsaved_edits_survive_a_restart_encrypted_and_are_retried() {
    let desk = desk("restart");
    desk.put(fields("買豆漿", Some("20261226")));
    assert_eq!(
        desk.wire(),
        format!("v1;e=g~{HANDLE}~p~0~td~買豆漿~20261226")
    );
    desk.job
        .save_edits(GOOGLE, &|| Ok("at".to_string()), &|_| None, TAIPEI);
    let failed = format!("v1;e=g~{HANDLE}~f~0~td~買豆漿~20261226");
    assert_eq!(desk.wire(), failed);
    let raw = std::fs::read(desk.file()).unwrap();
    let title = "買豆漿".as_bytes();
    assert!(!raw.windows(title.len()).any(|w| w == title));

    outbox::restart(&desk.dir);
    assert_eq!(desk.wire(), failed);
    assert_eq!(
        crate::accounts::unsaved_edits(crate::accounts::Account::TodoGoogle, WIDGET, &desk.dir),
        1
    );
    // 間隔還沒到：不送
    let service = Service::google();
    desk.send(&service);
    assert!(service.with(|s| s.seen.is_empty()));
    let now = super::super::now_utc_secs();
    assert!(!desk.outbox.has_due(now + 50) && desk.outbox.has_due(now + 61));
    // 使用者按重試：馬上送
    desk.outbox.resolve(HANDLE, Choice::Retry);
    desk.send(&service);
    assert_eq!(service.patches().len(), 1);
    assert_eq!(
        desk.wire(),
        format!("v1;e=g~{HANDLE}~s~0~td~買豆漿~20261226")
    );
    assert!(!desk.file().exists());
    // 確認之前就開始的抓取可能是舊內容；之後的才算
    let before = 0;
    desk.outbox.forget_saved(WIDGET, before);
    assert!(desk.wire().contains("~s~"));
    let mark = desk.outbox.mark();
    desk.outbox.forget_saved("別張卡片", mark);
    assert!(desk.wire().contains("~s~"));
    desk.outbox.forget_saved(WIDGET, mark);
    assert_eq!(desk.wire(), "");
    // 送出的卡片已經移除：其他卡片同步幾次之後移除
    let (base, mine) = (
        fields("買豆漿", Some("20261226")),
        fields("買米漿", Some("20261226")),
    );
    desk.outbox.put(HANDLE, false, base, mine);
    desk.send(&service);
    assert!(desk.wire().contains("~s~"));
    for _ in 0..12 {
        desk.outbox.forget_saved("別張卡片", desk.outbox.mark());
    }
    assert_eq!(desk.wire(), "");
}

#[test]
fn retries_back_off_and_respect_the_service() {
    let desk = desk("backoff");
    desk.put(fields("買豆漿", None));
    let mut now = 1_000_000;
    let mut waits = Vec::new();
    for _ in 0..8 {
        let ticket = desk.outbox.next(desk.outbox.epoch(), now).unwrap();
        let failed = Outcome::Failed { retry_after: None };
        desk.outbox.settle(&ticket, failed, WIDGET, now);
        let wait = (1..100_000).find(|s| desk.outbox.has_due(now + s)).unwrap();
        waits.push(wait);
        now += wait;
    }
    assert_eq!(waits, [60, 120, 240, 480, 960, 1_920, 3_600, 3_600]);
    let ticket = desk.outbox.next(desk.outbox.epoch(), now).unwrap();
    let busy = Outcome::Failed {
        retry_after: Some(7_200),
    };
    desk.outbox.settle(&ticket, busy, WIDGET, now);
    assert!(!desk.outbox.has_due(now + 7_199) && desk.outbox.has_due(now + 7_200));
}

/// 送出期間又改了一次：先存好的當作起點，再送最後的內容，不會誤判成別人改的。
/// 「立即更新」提前送出沒存成功的修改，但不早於服務要求的時間，也不碰等使用者決定的修改。
#[test]
fn a_press_sends_failed_edits_early_but_not_before_the_service_allows() {
    let desk = desk("press");
    let failed = |retry_after| Outcome::Failed { retry_after };
    let settle = |outcome, now| {
        let ticket = desk.outbox.next(desk.outbox.epoch(), now).unwrap();
        desk.outbox.settle(&ticket, outcome, WIDGET, now);
    };
    desk.put(fields("買豆漿", None));
    settle(failed(None), 1_000);
    assert!(!desk.outbox.has_due(1_001));
    desk.outbox.retry_now(1_001);
    assert!(desk.outbox.has_due(1_001));

    settle(failed(Some(600)), 2_000);
    desk.outbox.retry_now(2_001);
    assert!(!desk.outbox.has_due(2_599) && desk.outbox.has_due(2_600));

    let theirs = fields("買米", None);
    settle(Outcome::Conflict(theirs), 2_600);
    let open = desk.wire();
    desk.outbox.retry_now(9_000);
    assert!(!desk.outbox.has_due(9_000));
    assert_eq!(desk.wire(), open);
}

/// 一次按下只有一輪，做完一定回報；馬上再按不會再連線。沒有連結帳號，不會連網。
#[test]
fn a_press_runs_one_round_and_reports_the_result() {
    use deskkit_common::refresh::{Outcome, RESULT_KEY};
    let mut desk = desk("round");
    desk.job.widget_id = "com.example.unlinked".to_string();
    desk.job.target.clone_from(&desk.job.widget_id);
    let results = |desk: &Desk| -> Vec<Option<Outcome>> {
        let told = desk.rx.try_iter().filter(|u| u.key == RESULT_KEY);
        told.map(|u| Outcome::from_wire(&u.value)).collect()
    };
    desk.job.sync_by_user();
    assert_eq!(results(&desk), [Some(Outcome::Done)]);
    desk.job.sync_by_user();
    assert_eq!(results(&desk), [Some(Outcome::TooSoon)]);
}

/// 刪除待辦小工具的資料：還沒存回的修改一起刪除、不再送出，登入保留。
#[test]
fn discarded_edits_are_never_sent() {
    use crate::accounts::discard_unsaved_todo_edits;
    let desk = desk("discard");
    let service = Service::google();
    let pause = |paused| crate::accounts::pause_todo_edits(WIDGET, &desk.dir, paused);
    // 還可以復原的期間不送；復原後照常送出
    pause(true);
    desk.put(fields("買豆腐", Some("20261225")));
    desk.send(&service);
    assert!(service.with(|s| s.seen.is_empty()) && desk.outbox.unsaved() == 1);
    pause(false);
    desk.send(&service);
    assert_eq!(service.patches(), [json!({ "title": "買豆腐" })]);

    let service = Service::google();
    let desk = super::tests::desk("discard2");
    crate::accounts::pause_todo_edits(WIDGET, &desk.dir, true);
    desk.put(fields("買豆漿", None));
    assert_eq!(discard_unsaved_todo_edits(WIDGET, &desk.dir), Ok(()));
    assert!(!desk.file().exists());
    desk.send(&service);
    assert!(service.with(|s| s.seen.is_empty()));
    assert!(secret_store::load(&desk.dir, &GOOGLE.secret_name(WIDGET).unwrap()).is_some());
    // 之後重新加入小工具，新的修改照常送出
    desk.put(fields("買米", Some("20261225")));
    desk.send(&service);
    assert_eq!(service.patches(), [json!({ "title": "買米" })]);
}

/// 檔案或備份被鎖住時刪除會回報失敗：修改都在、維持暫停，放開後再試就成功。
#[test]
fn a_locked_file_keeps_the_package_paused() {
    use crate::accounts::discard_unsaved_todo_edits as discard;
    let service = Service::google();
    let desk = desk("locked-discard");
    desk.put(fields("買豆漿", None));
    let backup = desk.dir.join("backups/b1/secrets");
    std::fs::create_dir_all(&backup).unwrap();
    let backup = backup.join(desk.file().file_name().unwrap());
    for path in [desk.file(), backup.clone()] {
        std::fs::write(&backup, "x").unwrap();
        let held = secret_store::tests::lock(&path);
        assert!(discard(WIDGET, &desk.dir).is_err(), "{path:?}");
        drop(held);
        assert!(path.exists() && desk.outbox.unsaved() == 1);
        assert!(crate::accounts::has_unsaved_todo_edits(WIDGET, &desk.dir));
        desk.send(&service);
        assert!(service.with(|s| s.seen.is_empty()));
    }
    assert_eq!(discard(WIDGET, &desk.dir), Ok(()));
    assert!(!desk.file().exists() && !backup.exists());
    assert!(!crate::accounts::has_unsaved_todo_edits(WIDGET, &desk.dir));
}

/// 有沒有未存的修改：存好後沒有；重新啟動後、檔案鎖住或損毀時都算有，查詢不會更動檔案。
#[test]
fn unsaved_edits_are_reported_even_when_unreadable() {
    let desk = desk("has-unsaved");
    let has = || crate::accounts::has_unsaved_todo_edits(WIDGET, &desk.dir);
    assert!(!has());
    desk.put(fields("買豆漿", None));
    assert!(has());
    outbox::restart(&desk.dir);
    let held = secret_store::tests::lock(&desk.file());
    assert!(has());
    drop(held);
    assert!(has() && desk.outbox.unsaved() == 1);
    desk.send(&Service::google());
    assert!(!has());

    outbox::restart(&desk.dir);
    std::fs::write(desk.file(), "damaged").unwrap();
    assert!(has());
    assert_eq!(std::fs::read(desk.file()).unwrap(), b"damaged");
    assert!(!crate::accounts::has_unsaved_todo_edits(
        "com.example.other",
        &desk.dir
    ));
}

#[test]
fn a_newer_edit_during_sending_is_sent_next() {
    let desk = desk("newer");
    let service = Service::google();
    desk.put(fields("買豆漿", Some("20261225")));
    let again = std::cell::Cell::new(true);
    desk.job.save_edits(
        GOOGLE,
        &|| Ok("at".to_string()),
        &|request| {
            if request.method == "PATCH" && again.replace(false) {
                desk.outbox
                    .put(HANDLE, false, milk(), fields("買米漿", Some("20261225")));
            }
            service.send(request)
        },
        TAIPEI,
    );
    assert_eq!(
        service.patches(),
        [json!({ "title": "買豆漿" }), json!({ "title": "買米漿" })]
    );
    assert!(desk.wire().contains("~s~0~t~買米漿~"), "{}", desk.wire());
    // 改回原樣：沒有要存的內容
    let desk = super::tests::desk("revert");
    desk.put(fields("買豆漿", Some("20261225")));
    desk.put(milk());
    let service = Service::google();
    desk.send(&service);
    assert_eq!(desk.wire(), "");
    assert!(service.with(|s| s.seen.is_empty()));
}

#[test]
fn the_user_settles_a_conflict() {
    let desk = desk("conflict");
    let service = Service::google();
    service.with(|s| s.change(&json!({ "title": "買優格", "due": "2026-12-31T00:00:00.000Z" })));
    desk.put(fields("買豆漿", Some("20261225")));
    desk.send(&service);
    assert_eq!(
        desk.wire(),
        format!("v1;e=g~{HANDLE}~c~0~t~買豆漿~20261225~買優格~20261231")
    );
    // 還沒決定：不自動送出，也不會被新的修改蓋掉
    desk.put(fields("別的", None));
    desk.send(&service);
    assert!(service.patches().is_empty() && desk.wire().contains("~c~"));
    // 決定之前服務又改了：再問一次
    service.with(|s| s.change(&json!({ "title": "買起司" })));
    desk.outbox.resolve(HANDLE, Choice::Mine);
    desk.send(&service);
    assert!(desk.wire().contains("~買起司~20261231"), "{}", desk.wire());
    desk.outbox.resolve(HANDLE, Choice::Mine);
    desk.send(&service);
    // 只有標題是使用者改的，日期維持服務上的
    assert_eq!(service.patches(), [json!({ "title": "買豆漿" })]);
    assert!(desk.wire().contains("~s~0~t~買豆漿~20261231"));

    desk.outbox.resolve(HANDLE, Choice::Drop);
    assert_eq!(desk.wire(), "");
}

/// 登出時捨棄；沒有登出就重新登入時要使用者確認才送。修改不會送到另一個帳號。
#[test]
fn edits_never_reach_another_account() {
    let desk = desk("accounts");
    let service = Service::google();
    desk.put(fields("買豆漿", None));
    // 登入途中不送；途中結束程式，下次也要確認
    desk.outbox.begin_change();
    desk.send(&service);
    outbox::restart(&desk.dir);
    assert!(desk.wire().contains("~h~"), "{}", desk.wire());
    desk.send(&service);
    // 取消登入：維持原樣
    let desk = super::tests::desk("accounts2");
    desk.put(fields("買豆漿", None));
    desk.outbox.begin_change();
    desk.outbox.end_sign_in(false);
    assert!(desk.wire().contains("~p~"));
    // 登入完成：不自動送
    desk.outbox.begin_change();
    desk.outbox.end_sign_in(true);
    assert!(desk.wire().contains("~h~"));
    desk.send(&service);
    assert!(service.with(|s| s.seen.is_empty()));

    // 取得權杖期間換了帳號：手上的權杖不可以拿來送
    desk.outbox.resolve(HANDLE, Choice::Retry);
    desk.job.save_edits(
        GOOGLE,
        &|| {
            desk.outbox.begin_change();
            desk.outbox.end_sign_in(true);
            Ok("at-old".to_string())
        },
        &|request| service.send(request),
        TAIPEI,
    );
    assert!(service.with(|s| s.seen.is_empty()));

    // 登出：全部捨棄，備份裡的副本也刪除
    let copy = desk.dir.join("backups/b1/secrets");
    std::fs::create_dir_all(&copy).unwrap();
    let copy = copy.join(desk.file().file_name().unwrap());
    std::fs::write(&copy, "x").unwrap();
    desk.outbox.begin_change();
    assert_eq!(desk.outbox.end_sign_out(false), 0);
    assert!(desk.wire().contains("~h~"), "登出失敗時保留");
    desk.outbox.begin_change();
    assert_eq!(desk.outbox.end_sign_out(true), 1);
    assert_eq!(desk.wire(), "");
    assert!(!desk.file().exists() && !copy.exists());
}

/// 按下按鈕的當下就回報，並立即寫入磁碟；沒有連結帳號時不留下任何東西。
#[test]
fn edits_from_the_card_are_recorded_at_once() {
    let desk = desk("card");
    let perms = [deskkit_common::host_actions::PERM_TODO_WRITE.to_string()];
    let config = std::collections::BTreeMap::new();
    let ctx = crate::ActionContext {
        widget_id: WIDGET,
        instance_key: WIDGET,
        config: &config,
        connection_config: &config,
        data_dir: &desk.dir,
        host_actions: &perms,
    };
    let path = format!("todo/edit?g~{HANDLE}~0~買牛奶~20261225~a%3Bb~");
    assert!(crate::dispatch(&path, &ctx, &desk.job.tx));
    let update = desk.rx.try_recv().unwrap();
    assert_eq!(update.key, deskkit_common::todo_wire::EDITS_KEY);
    assert_eq!(update.value, format!("v1;e=g~{HANDLE}~p~0~td~a%3Bb~"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !desk.file().exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(desk.file().exists());
    // 沒有權限、iCloud 與格式不對的都不受理
    let bare = crate::ActionContext {
        host_actions: &[],
        ..ctx
    };
    let _ = crate::dispatch(
        &format!("todo/resolve?g~{HANDLE}~drop"),
        &bare,
        &desk.job.tx,
    );
    assert_eq!(desk.outbox.unsaved(), 1);
    for bad in [
        format!("a~{HANDLE}~0~甲~~乙~"),
        format!("g~{HANDLE}~0~甲~~ ~"),
        format!("g~{HANDLE}~0~甲~~乙~20261332"),
        "g~../x|y~0~甲~~乙~".to_string(),
        format!("g~{HANDLE}~0~甲~~{}~", "字".repeat(501)),
    ] {
        assert_eq!(parse_edit(&bad), None, "{bad}");
    }
    desk.outbox.resolve(HANDLE, Choice::Drop);
}

/// 被截短或改寫的標題另外附上完整內容；重複的工作有標示。
#[test]
fn the_wire_carries_what_editing_needs() {
    let item = |title: &str| json!({ "title": title, "recurrence": { "pattern": {} } });
    let long = format!("a;b {}", "字".repeat(100));
    let task = |title: &str| super::super::TodoTask {
        src: super::super::Src::Microsoft,
        handle: HANDLE.to_string(),
        done: false,
        title: full_title(&item(title)),
        due: None,
        repeats: super::super::repeats(&item(title)),
    };
    let wire = build_state_wire(&[task(&long)], "ok", 1, None);
    assert!(wire.contains(&format!(";l=m~{HANDLE}~a%3Bb 字")), "{wire}");
    assert!(wire.ends_with(&format!(";r=m~{HANDLE}")), "{wire}");
    assert!(!build_state_wire(&[task("買 \n 牛奶")], "ok", 1, None).contains(";l="));
    assert_eq!(full_title(&json!({})), super::super::UNTITLED);
}
