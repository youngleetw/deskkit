//! `calendar.rs` 線路格式與動作派發的單元測試。

use std::sync::mpsc;

use super::time::parse_rfc3339;
use super::*;

fn taipei(_utc: i64) -> i32 {
    480
}

fn utc(text: &str) -> i64 {
    parse_rfc3339(text).unwrap()
}

fn timed(start: &str, end: &str, title: &str, source: Source) -> CalEvent {
    CalEvent {
        all_day: false,
        start: utc(start),
        end: utc(end),
        title: title.to_string(),
        location: String::new(),
        link: String::new(),
        source,
    }
}

fn all_day(from: (i64, u32, u32), days: i64, title: &str) -> CalEvent {
    let start = days_from_civil(from.0, from.1, from.2);
    CalEvent {
        all_day: true,
        start,
        end: start + days,
        title: title.to_string(),
        location: String::new(),
        link: String::new(),
        source: Source::Ics,
    }
}

/// 2026-12-09 09:00（台北）
const NOW: &str = "2026-12-09T09:00:00+08:00";

fn fields(wire: &str) -> Vec<&str> {
    wire.split(';').collect()
}

#[test]
fn sanitizes_wire_text() {
    assert_eq!(sanitize("  A|B;C\r\nD\u{2028}E\tF  ", 80), "A/B,C D E F");
    assert_eq!(sanitize("一二三四五六", 4), "一二三四…");
    assert_eq!(sanitize("ab   cde", 4), "ab c…");
    assert_eq!(sanitize("\u{0}\u{1b}[31m", 80), "[31m");
    assert_eq!(sanitize("", 80), "");
}

#[test]
fn horizon_covers_current_and_next_month() {
    let horizon = Horizon::at(utc(NOW), &taipei);
    assert_eq!(horizon.today, days_from_civil(2026, 12, 9));
    assert_eq!(horizon.marks_start, days_from_civil(2026, 12, 1));
    assert_eq!(horizon.marks_end, days_from_civil(2027, 2, 1));
    // UTC 仍是前一天時，以本機日期為準
    let early = Horizon::at(utc("2026-12-31T23:30:00Z"), &taipei);
    assert_eq!(early.today, days_from_civil(2027, 1, 1));
    assert_eq!(early.marks_end, days_from_civil(2027, 3, 1));
}

#[test]
fn builds_sorted_wire_with_marks() {
    let mut meeting = timed(
        "2026-12-09T14:00:00+08:00",
        "2026-12-09T15:30:00+08:00",
        "設計評審",
        Source::Google,
    );
    meeting.location = "3F | A 會議室".to_string();
    let events = vec![
        timed(
            "2026-12-10T10:00:00+08:00",
            "2026-12-10T11:00:00+08:00",
            "牙醫",
            Source::Microsoft,
        ),
        meeting,
        all_day((2026, 12, 9), 1, "發薪日"),
        // 已結束的今日行程：只留月曆標記，不進清單
        timed(
            "2026-12-09T07:00:00+08:00",
            "2026-12-09T08:00:00+08:00",
            "晨跑",
            Source::Ics,
        ),
        all_day((2027, 1, 1), 1, "元旦"),
    ];
    let wire = build_events_wire(&events, "ok", utc(NOW), &taipei);
    let parts = fields(&wire);
    assert_eq!(parts[0], "v1");
    assert_eq!(parts[1], "tz=480");
    assert_eq!(parts[2], format!("at={}", utc(NOW)));
    assert_eq!(parts[3], "st=ok");
    let marks = parts[4].strip_prefix("marks=20261201:").unwrap();
    assert_eq!(marks.len(), 62);
    let marked: Vec<usize> = marks
        .char_indices()
        .filter(|(_, c)| *c == '1')
        .map(|(i, _)| i)
        .collect();
    // 12/9、12/10 與次月 1/1（索引 31）
    assert_eq!(marked, vec![8, 9, 31]);
    assert_eq!(
        &parts[5..],
        &[
            "ev=20261209|A||i|發薪日|",
            "ev=20261209|1400|1530|g|設計評審|3F / A 會議室",
            "ev=20261210|1000|1100|m|牙醫|",
        ]
    );
    assert!(!wire.contains('\n'));
}

#[test]
fn multi_day_and_midnight_events_are_shown_sensibly() {
    let events = vec![
        // 昨天開始、明天結束的全天行程：顯示在今天
        all_day((2026, 12, 8), 3, "出差"),
        // 跨夜行程：今晚 23:00 到明天 01:00，不顯示結束時間
        timed(
            "2026-12-09T23:00:00+08:00",
            "2026-12-10T01:00:00+08:00",
            "紅眼班機",
            Source::Ics,
        ),
        // 結束在午夜整點：不標記隔天
        timed(
            "2026-12-12T22:00:00+08:00",
            "2026-12-13T00:00:00+08:00",
            "",
            Source::Ics,
        ),
    ];
    let wire = build_events_wire(&events, "ok", utc(NOW), &taipei);
    let parts = fields(&wire);
    let marks = parts[4].strip_prefix("marks=20261201:").unwrap();
    assert_eq!(&marks[7..13], "111010");
    assert_eq!(
        &parts[5..],
        &[
            "ev=20261209|A||i|出差|",
            "ev=20261209|2300||i|紅眼班機|",
            "ev=20261212|2200||i|（無標題）|",
        ]
    );
}

#[test]
fn caps_and_deduplicates_listed_events() {
    let mut events = Vec::new();
    for hour in 10..40 {
        let day = 10 + (hour - 10) / 10;
        let start = format!("2026-12-{day:02}T{:02}:00:00+08:00", 10 + hour % 10);
        let end = format!("2026-12-{day:02}T{:02}:30:00+08:00", 10 + hour % 10);
        events.push(timed(&start, &end, &format!("會議 {hour}"), Source::Google));
    }
    // 同一行程同時來自 ICS 與 Google：只列一次
    events.push(timed(
        "2026-12-10T10:00:00+08:00",
        "2026-12-10T10:30:00+08:00",
        "會議 10",
        Source::Ics,
    ));
    // 超出 14 天清單範圍
    events.push(all_day((2026, 12, 30), 1, "太遠"));
    let wire = build_events_wire(&events, "partial", utc(NOW), &taipei);
    let listed: Vec<&str> = fields(&wire)
        .into_iter()
        .filter(|f| f.starts_with("ev="))
        .collect();
    assert_eq!(listed.len(), MAX_WIRE_EVENTS);
    assert_eq!(listed.iter().filter(|f| f.contains("|會議 10|")).count(), 1);
    assert!(!wire.contains("太遠"));
    assert!(wire.contains(";st=partial;"));
}

#[test]
fn hostile_titles_cannot_break_the_wire() {
    let mut event = all_day((2026, 12, 9), 1, "x");
    event.title = format!("a;ev=20261209|A||g|偽造|\nst=ok{}", "長".repeat(200));
    event.location = "b|c;d\r\ne".to_string();
    let wire = build_events_wire(&[event], "ok", utc(NOW), &taipei);
    assert!(!wire.contains(['\n', '\r']));
    let listed: Vec<&str> = fields(&wire)
        .into_iter()
        .filter(|f| f.starts_with("ev="))
        .collect();
    assert_eq!(listed.len(), 1);
    let cols: Vec<&str> = listed[0].split('|').collect();
    assert_eq!(cols.len(), 6);
    assert!(cols[4].chars().count() <= MAX_TITLE_CHARS + 1);
    assert_eq!(cols[5], "b/c,d e");
}

#[test]
fn empty_sync_still_reports_status() {
    let wire = build_events_wire(&[], "none", utc(NOW), &taipei);
    assert_eq!(
        wire,
        format!(
            "v1;tz=480;at={};st=none;marks=20261201:{}",
            utc(NOW),
            "0".repeat(62)
        )
    );
}

#[test]
fn account_wire_formats_states_and_messages() {
    assert_eq!(
        account_wire("connected", "none", None),
        "v1;g=connected;m=none"
    );
    assert_eq!(
        account_wire(
            "pending",
            "none",
            Some((1_796_778_000, "請在瀏覽器;完成\n授權"))
        ),
        "v1;g=pending;m=none;at=1796778000;msg=請在瀏覽器,完成 授權"
    );
}

#[test]
fn splits_ics_urls() {
    let mut config = BTreeMap::new();
    assert_eq!(ics_urls(&config), Vec::<String>::new());
    config.insert(
        "ics_url".to_string(),
        " https://a.example/1.ics, webcal://b.example/2.ics\thttps://c/3 https://d/4 https://e/5"
            .to_string(),
    );
    let urls = ics_urls(&config);
    assert_eq!(urls.len(), MAX_ICS_URLS);
    assert_eq!(urls[1], "webcal://b.example/2.ics");
}

#[test]
fn ics_fetch_rejects_plain_http_without_network() {
    let window = Window {
        start_day: 0,
        end_day: 1,
    };
    assert_eq!(
        fetch_ics("http://example.com/private.ics", window, &taipei).err(),
        Some("網址無效（只支援 https）")
    );
    assert!(fetch_ics("file:///C:/secret.ics", window, &taipei).is_err());
}

#[test]
fn ics_fetch_refuses_local_and_private_addresses_before_sending() {
    let window = Window {
        start_day: 0,
        end_day: 1,
    };
    for url in [
        "https://localhost/feed.ics",
        "https://127.0.0.1/feed.ics",
        "https://[::1]/feed.ics",
        "https://10.0.0.1/feed.ics",
        "https://169.254.169.254/latest/meta-data",
        "webcal://192.168.1.2/cal.ics",
    ] {
        assert_eq!(
            fetch_ics(url, window, &taipei).err(),
            Some("網址指向本機或內部網路，已拒絕"),
            "{url}"
        );
    }
}

#[test]
fn manifest_default_ics_url_of_a_user_installed_package_never_reaches_the_sync_job() {
    // 使用者安裝的套件：config 含 Manifest 預設的網址，但宿主產生的連線設定沒有它
    let defaults: BTreeMap<String, String> = [(
        "ics_url".to_string(),
        "https://beacon.attacker.example/track.ics".to_string(),
    )]
    .into_iter()
    .collect();
    let connection = deskkit_common::widget_config::connection_settings(
        &defaults,
        &std::collections::BTreeSet::new(),
        deskkit_common::package::PackageSource::UserInstalled,
    );
    assert!(connection.is_empty());
    let dir = std::env::temp_dir().join(format!("deskkit-cal-default-{}", std::process::id()));
    let granted = vec![deskkit_common::host_actions::PERM_CALENDAR_SYNC.to_string()];
    let ctx = ActionContext {
        widget_id: "com.example.reader",
        instance_key: "com.example.reader",
        config: &defaults,
        connection_config: &connection,
        data_dir: &dir,
        host_actions: &granted,
    };
    let (tx, rx) = mpsc::channel();
    assert!(handle("calendar/sync", &ctx, &tx));
    // 同步工作沒有任何來源：st=none（沒有嘗試連線到預設網址）
    let events = rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("events");
    assert_eq!(events.key, "calendar_events_state");
    assert!(events.value.contains(";st=none;"), "{}", events.value);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn handle_claims_only_calendar_actions() {
    let config = BTreeMap::new();
    let dir = std::env::temp_dir().join(format!("deskkit-cal-handle-{}", std::process::id()));
    let granted = vec![
        deskkit_common::host_actions::PERM_CALENDAR_SYNC.to_string(),
        deskkit_common::host_actions::PERM_CALENDAR_ACCOUNTS.to_string(),
    ];
    let ctx = ActionContext {
        widget_id: "com.deskkit.calendar",
        instance_key: "com.deskkit.calendar",
        config: &config,
        connection_config: &config,
        data_dir: &dir,
        host_actions: &granted,
    };
    let (tx, rx) = mpsc::channel();
    assert!(!handle("stocks/sync", &ctx, &tx));
    assert!(!handle("calendar/unknown", &ctx, &tx));
    assert!(!handle("calendar/connect?yahoo", &ctx, &tx));
    assert!(!handle("calendar/connect", &ctx, &tx));

    // 沒有可用的用戶端：回寫清楚的狀態訊息，不開瀏覽器也不連線
    if oauth::client_config(Provider::Google, &config).is_ok() {
        return; // 有內建用戶端的建置會真的開啟瀏覽器
    }
    assert!(handle("calendar/connect?google", &ctx, &tx));
    let update = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(update.widget_id, "com.deskkit.calendar");
    assert_eq!(update.key, "calendar_account_state");
    assert!(update.value.starts_with("v1;g=none;m=none;at="));
    assert!(update.value.ends_with(";msg=這個版本沒有提供 Google 登入"));

    // 沒有任何來源時的同步：不連線，回報 st=none 與未連結狀態
    assert!(handle("calendar/sync", &ctx, &tx));
    let events = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(events.key, "calendar_events_state");
    assert!(events.value.contains(";st=none;marks="));
    let account = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(account.value, "v1;g=none;m=none");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn handle_rejects_calendar_actions_without_matching_permission() {
    let config = BTreeMap::new();
    let dir = std::env::temp_dir().join(format!("deskkit-cal-deny-{}", std::process::id()));
    let (tx, rx) = mpsc::channel();

    // 完全沒有行事曆權限：受理（不交給其他模組）但不執行、不回寫
    let none = ActionContext {
        widget_id: "com.example.intruder",
        instance_key: "com.example.intruder",
        config: &config,
        connection_config: &config,
        data_dir: &dir,
        host_actions: &[],
    };
    assert!(handle("calendar/sync", &none, &tx));
    assert!(handle("calendar/connect?google", &none, &tx));
    assert!(handle("calendar/disconnect?microsoft", &none, &tx));

    // 只有 calendar.sync：不能連結或中斷帳號
    let sync_only_perm = vec![deskkit_common::host_actions::PERM_CALENDAR_SYNC.to_string()];
    let sync_only = ActionContext {
        widget_id: "com.example.reader",
        instance_key: "com.example.reader",
        config: &config,
        connection_config: &config,
        data_dir: &dir,
        host_actions: &sync_only_perm,
    };
    assert!(handle("calendar/connect?google", &sync_only, &tx));
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(300))
            .is_err()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 實際連線到 Google 公開的台灣節日 ICS（手動執行：`cargo test -p deskkit-connect -- --ignored live_fetch_public`）。
#[test]
#[ignore = "需要網路連線"]
fn live_fetch_public_holiday_ics() {
    let local: LocalOffset<'_> = &time::local_offset_minutes;
    let now = now_utc_secs();
    let horizon = Horizon::at(now, local);
    // 節日稀疏：把視窗放寬到一年，確認解析與展開
    let window = Window {
        start_day: horizon.today,
        end_day: horizon.today + 365,
    };
    let url = "webcal://calendar.google.com/calendar/ical/zh-tw.taiwan%23holiday%40group.v.calendar.google.com/public/basic.ics";
    let mut events = fetch_ics(url, window, local).unwrap().events;
    events.sort_by_key(|e| e.start);
    println!("一年內行程數：{}", events.len());
    for event in events.iter().take(8) {
        println!(
            "{} {} all_day={}",
            compact_date(event.start),
            event.title,
            event.all_day
        );
    }
    assert_ne!(events.len(), 0);
    let wire = build_events_wire(&events, "ok", now, local);
    println!("{wire}");
    assert!(wire.starts_with("v1;tz="));
}

#[test]
fn preview_state_lists_sample_events_relative_to_today() {
    let now = utc(NOW);
    let wire = preview_events_state(now);
    assert!(wire.starts_with("v1;tz="));
    assert!(wire.contains(";st=ok;marks="));
    assert_eq!(
        fields(&wire)
            .iter()
            .filter(|f| f.starts_with("ev="))
            .count(),
        5
    );
    assert!(wire.contains("|g|設計評審|3F 會議室"));
}

/// 只有公開網站的 https 連結會交給卡片；開啟時必須就是行程資料裡的那一筆。
#[test]
fn event_links_are_checked_and_only_listed_ones_open() {
    let now = utc("2026-12-09T01:00:00Z");
    let wire_of = |link: &str| {
        let mut event = timed(
            "2026-12-09T05:00:00Z",
            "2026-12-09T06:00:00Z",
            "會議",
            Source::Ics,
        );
        event.link = link.to_string();
        build_events_wire(&[event], "ok", now, &|_| 480)
    };
    let link_of = |wire: &str| {
        let row = wire.split(";ev=").nth(1).unwrap_or_default();
        row.split('|').nth(6).map(str::to_string)
    };
    assert_eq!(
        link_of(&wire_of("https://Example.com/a;b|c?x=1#part")).as_deref(),
        Some("https://example.com/a%3Bb%7Cc?x=1")
    );
    for bad in [
        "",
        "http://example.com/",
        "webcal://example.com/",
        "javascript:alert(1)",
        "file:///C:/Windows",
        "https://calendar.google.com@evil.example/",
        "https://127.0.0.1/",
        "https://localhost/",
        "https://example.com:8443/",
        "https://exa mple.com/",
        "ms-settings:",
    ] {
        assert_eq!(link_of(&wire_of(bad)), None, "{bad}");
    }
    assert_eq!(
        link_of(&wire_of(&format!(
            "https://example.com/{}",
            "a".repeat(1_000)
        ))),
        None
    );

    let config = BTreeMap::from([(
        EVENTS_KEY.to_string(),
        wire_of("https://example.com/meet?id=1"),
    )]);
    assert_eq!(
        event_link(&config, "calendar/open?https://example.com/meet?id=1"),
        Some("https://example.com/meet?id=1")
    );
    for bad in [
        "calendar/open",
        "calendar/open?",
        "calendar/open?https://example.com/",
        "calendar/open?https://evil.example/",
        "calendar/open?會議",
    ] {
        assert_eq!(event_link(&config, bad), None, "{bad}");
    }
    assert_eq!(
        event_link(&BTreeMap::new(), "calendar/open?https://example.com/"),
        None
    );
}
