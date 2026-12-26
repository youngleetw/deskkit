//! 以 API 金鑰讀取的服務：以官方文件中的回應範例測試，不連網。

use deskkit_common::SecretText;

use super::super::key_check::{self, KeyState};
use super::super::keys::{self, SERVICES};
use super::super::parallel::Parallel;
use super::*;

/// 測試用的假金鑰；任何訊息與檔案都不應出現它。
const KEY: &str = "tp-KEYSECRET0123456789";

fn keyed(dir: &Dir, id: &str) {
    dir.save(id, &keys::session_of(KEY));
}

fn read(id: &str, body: &str) -> Result<UsageSnapshot, String> {
    let dir = Dir::new();
    keyed(&dir, id);
    let world = Script::new([reply(200, body)]);
    match fetch_once(id, &world, &dir) {
        FetchOutcome::Ok(snapshot) => Ok(snapshot),
        FetchOutcome::Err(text) => Err(text),
        FetchOutcome::SignedOut => Err("signed out".to_string()),
        FetchOutcome::Later => Err("later".to_string()),
    }
}

fn amount(id: &str, body: &str) -> Option<(u64, Unit)> {
    let snapshot = read(id, body).ok()?;
    snapshot.quotas.iter().find_map(|q| match q.window {
        Window::Balance { hundredths, unit } => Some((hundredths, unit)),
        _ => None,
    })
}

#[allow(clippy::too_many_lines)] // 一個服務一筆範例
#[test]
fn documented_balances_are_read() {
    let cases: &[(&str, &str, u64, Unit)] = &[
        (
            "deepseek",
            r#"{"is_available":true,"balance_infos":[{"currency":"CNY","total_balance":"110.00","granted_balance":"10.00","topped_up_balance":"100.00"}]}"#,
            11_000,
            Unit::Cny,
        ),
        (
            "moonshot",
            r#"{"code":0,"data":{"available_balance":49.58894,"voucher_balance":46.58893,"cash_balance":3.00001},"status":true}"#,
            4_958,
            Unit::Usd,
        ),
        // 欠費：沒有可以使用的餘額
        (
            "moonshotcn",
            r#"{"code":0,"data":{"available_balance":-2.5}}"#,
            0,
            Unit::Cny,
        ),
        (
            "manus",
            r#"{"ok":true,"data":{"total_credits":1500}}"#,
            150_000,
            Unit::Points,
        ),
        (
            "venice",
            r#"{"data":{"balances":{"USD":10.5,"DIEM":3}}}"#,
            1_050,
            Unit::Usd,
        ),
        (
            "venice",
            r#"{"data":{"balances":{"USD":0,"BUNDLED_CREDITS":20}}}"#,
            2_000,
            Unit::Points,
        ),
        (
            "siliconflow",
            r#"{"code":20000,"data":{"totalBalance":"88.88"}}"#,
            8_888,
            Unit::Usd,
        ),
        (
            "vercel",
            r#"{"balance":"95.50","total_used":"4.50"}"#,
            9_550,
            Unit::Usd,
        ),
        (
            "fal",
            r#"{"credits":{"current_balance":24.5,"currency":"USD"}}"#,
            2_450,
            Unit::Usd,
        ),
        ("linkup", r#"{"balance":123.456}"#, 12_345, Unit::Points),
        ("meshy", r#"{"balance":1000}"#, 100_000, Unit::Points),
        (
            "tripo",
            r#"{"code":0,"data":{"balance":100,"frozen":0}}"#,
            10_000,
            Unit::Points,
        ),
        (
            "soniox",
            r#"{"available_balance_usd":"12.50","invoice_billing_enabled":false}"#,
            1_250,
            Unit::Usd,
        ),
        (
            "trustedrouter",
            r#"{"data":{"remaining":"7.25"}}"#,
            725,
            Unit::Usd,
        ),
        ("hyper", r#"{"balance":500}"#, 50_000, Unit::Points),
        (
            "aiand",
            r#"{"balance":"42.75","currency":"usd"}"#,
            4_275,
            Unit::Usd,
        ),
        ("sofya", r#"{"credits":900}"#, 90_000, Unit::Points),
        (
            "morse",
            r#"{"account":{"balance_micros":2500000}}"#,
            250,
            Unit::Usd,
        ),
        (
            "morse",
            r#"{"spend_remaining":{"micros":1000000},"account":{"balance_micros":2500000}}"#,
            100,
            Unit::Usd,
        ),
        (
            "ollama",
            r#"{"included":{"balance_usd":72.5,"allowance_usd":100},"purchased":{"balance_usd":25}}"#,
            2_500,
            Unit::Usd,
        ),
    ];
    for (id, body, hundredths, unit) in cases {
        assert_eq!(amount(id, body), Some((*hundredths, *unit)), "{id}");
    }
}

/// 餘額的組成照服務回報的寫；欠費（負數）或缺一部分時只有餘額。
#[test]
fn a_balance_is_split_only_as_reported() {
    let parts = |id: &str, body: &str| {
        let snapshot = read(id, body).expect(id);
        let part = |q: &Quota| match q.window {
            Window::Part { hundredths, .. } => Some((q.group.clone(), hundredths)),
            _ => None,
        };
        snapshot.quotas.iter().filter_map(part).collect::<Vec<_>>()
    };
    let deepseek = r#"{"balance_infos":[{"currency":"CNY","total_balance":"110.00","granted_balance":"10.00","topped_up_balance":"100.00"}]}"#;
    let wanted = [("儲值".to_string(), 10_000), ("贈送".to_string(), 1_000)];
    assert_eq!(parts("deepseek", deepseek), wanted);
    let debt = r#"{"data":{"available_balance":4.0,"voucher_balance":5.0,"cash_balance":-1.0}}"#;
    assert_eq!(parts("moonshot", debt), []);
    assert_eq!(
        parts("moonshotcn", r#"{"data":{"available_balance":4}}"#),
        []
    );
    // 兩種幣別不比大小：空的不算；都有錢時先列人民幣，另一種自成一項
    let both = |cny: &str, usd: &str| {
        format!(
            r#"{{"balance_infos":[{{"currency":"USD","total_balance":"{usd}"}},{{"currency":"CNY","total_balance":"{cny}"}}]}}"#
        )
    };
    assert_eq!(
        amount("deepseek", &both("0.00", "5.00")),
        Some((500, Unit::Usd))
    );
    assert_eq!(parts("deepseek", &both("0.00", "5.00")), []);
    assert_eq!(
        amount("deepseek", &both("3.00", "0")),
        Some((300, Unit::Cny))
    );
    assert_eq!(amount("deepseek", &both("0", "0")), Some((0, Unit::Cny)));
    let two = both("3.00", "5.00");
    assert_eq!(amount("deepseek", &two), Some((300, Unit::Cny)));
    assert_eq!(parts("deepseek", &two), [("美元餘額".to_string(), 500)]);
    // 寫進快取再讀出來，交給小工具的內容相同；設定頁只寫總額
    let dir = Dir::new();
    keyed(&dir, "deepseek");
    let snapshot = read("deepseek", deepseek).expect("usage");
    crate::ai_login::record(&dir.0, "deepseek", &FetchOutcome::Ok(snapshot));
    let live = crate::ai_login::last_live_state(&dir.0).expect("live");
    let wire = "deepseek;ok;;,balance,,,110.00,cny;儲值,part,,,100.00,cny;贈送,part,,,10.00,cny";
    assert!(live.contains(wire), "{live}");
    let shown = crate::ai_login::usage_line("deepseek", &dir.0);
    assert_eq!(shown.as_deref(), Some("餘額 ¥110.00"));
    let snapshot = read("deepseek", &two).expect("usage");
    crate::ai_login::record(&dir.0, "deepseek", &FetchOutcome::Ok(snapshot));
    let shown = crate::ai_login::usage_line("deepseek", &dir.0);
    assert_eq!(shown.as_deref(), Some("餘額 ¥3.00，美元餘額 $5.00"));
}

#[allow(clippy::too_many_lines)] // 一個服務一筆範例
#[test]
fn documented_quotas_are_read() {
    let at = |text: &str| parse_iso8601_unix(text);
    let check = |id: &str, body: &str, wanted: &[(&str, &str, u8, Option<u64>)]| {
        let snapshot = read(id, body).expect(id);
        let found = rows(&snapshot);
        let wanted: Vec<_> = wanted
            .iter()
            .map(|(g, w, used, reset)| (*g, (*w).to_string(), *used, *reset))
            .collect();
        assert_eq!(found, wanted, "{id}");
    };
    let soon = u64::try_from(NOW).expect("now") + 3_600;
    let later = soon + 3 * 86_400;
    let glm = |list: &str| format!(r#"{{"code":200,"data":{{"limits":[{list}]}},"success":true}}"#);
    let tokens = |used: u8, reset: u64| {
        format!(r#"{{"type":"TOKENS_LIMIT","percentage":{used},"nextResetTime":{reset}000}}"#)
    };
    let mcp = r#"{"type":"TIME_LIMIT","percentage":7,"currentValue":7,"usage":100}"#;
    let one = glm(&format!("{},{mcp}", tokens(18, soon)));
    check(
        "zai",
        &one,
        &[("", "18000", 18, Some(soon)), ("MCP", "2592000", 7, None)],
    );
    let two = glm(&format!("{},{}", tokens(42, later), tokens(18, soon)));
    check(
        "zhipu",
        &two,
        &[
            ("", "18000", 18, Some(soon)),
            ("", "604800", 42, Some(later)),
        ],
    );
    // 重置在三天後的不是 5 小時
    check(
        "zai",
        &glm(&tokens(42, later)),
        &[("", "604800", 42, Some(later))],
    );
    // 一週快結束時，每週的額度可能比 5 小時的先重置：分不出來就不寫時段
    let sooner = soon - 600;
    check(
        "zai",
        &glm(&format!("{},{}", tokens(18, soon), tokens(42, sooner))),
        &[("", "", 42, Some(sooner)), ("", "", 18, Some(soon))],
    );
    // 還沒開始用的 5 小時額度沒有重置時間；另一項在好幾天後，所以分得出來
    let idle = r#"{"type":"TOKENS_LIMIT","percentage":0}"#;
    check(
        "zai",
        &glm(&format!("{},{idle}", tokens(42, later))),
        &[("", "18000", 0, None), ("", "604800", 42, Some(later))],
    );
    check(
        "ollama",
        r#"{"included":{"balance_usd":72.5,"allowance_usd":100,"period":{"until":"2026-10-15T09:30:00Z"}},"purchased":{"balance_usd":0}}"#,
        &[("", "2592000", 28, at("2026-10-15T09:30:00Z"))],
    );
    check(
        "ollama",
        r#"{"included":{"session":{"remaining_percent":75,"resets_at":"2026-10-01T07:00:00Z"},"weekly":{"remaining_percent":40,"resets_at":"2026-10-05T00:00:00Z"}}}"#,
        &[
            ("", "", 25, at("2026-10-01T07:00:00Z")),
            ("", "604800", 60, at("2026-10-05T00:00:00Z")),
        ],
    );
    check(
        "elevenlabs",
        r#"{"tier":"creator","character_count":25000,"character_limit":100000,"next_character_count_reset_unix":1798000000}"#,
        &[("", "credits", 25, Some(1_798_000_000))],
    );
    check(
        "stepfun",
        r#"{"plan":{"name":"Plus"},"quota":{"credit_buckets":[{"total":"1000","remaining":"400","used_percent":60,"resets_at_ms":1798000000000}]}}"#,
        &[("", "credits", 60, Some(1_798_000_000))],
    );
    check(
        "mimo",
        r#"{"plan_code":"lite","quota":{"total_credits":100,"used_credits":10,"remaining_credits":90},"period":{"end_at":"2026-10-01 00:00:00"}}"#,
        &[("", "credits", 10, at("2026-10-01T00:00:00Z"))],
    );
    check(
        "factory",
        r#"{"limits":{"standard":{"fiveHour":{"usedPercent":12,"windowEnd":null},"weekly":{"usedPercent":30,"windowEnd":"2026-10-01T00:00:00Z"},"monthly":{"unlimited":true,"usedPercent":0}},"core":{"weekly":{"usedPercent":5}}}}"#,
        &[
            ("", "18000", 12, None),
            ("", "604800", 30, at("2026-10-01T00:00:00Z")),
            ("Core", "604800", 5, None),
        ],
    );
    check(
        "tavily",
        r#"{"key":{"usage":150},"account":{"current_plan":"Bootstrap","plan_usage":500,"plan_limit":15000}}"#,
        &[("", "credits", 3, None)],
    );
    check(
        "synthetic",
        r#"{"subscription":{"limit":135,"requests":27,"renewsAt":"2026-10-01T00:00:00.000Z"}}"#,
        &[("", "", 20, at("2026-10-01T00:00:00.000Z"))],
    );
    check(
        "devpass",
        r#"{"data":{"devPlan":"pro","devPlanCreditsUsed":"20","devPlanCreditsLimit":"80","devPlanDailyCreditsUsed":"1","devPlanDailyLimit":"10","devPlanDayResetsAt":"2026-10-01T00:00:00Z"}}"#,
        &[
            ("", "86400", 10, at("2026-10-01T00:00:00Z")),
            ("", "credits", 25, None),
        ],
    );
    check(
        "neuralwatt",
        r#"{"balance":{"credits_remaining_usd":5},"subscription":{"plan":"standard","kwh_included":20,"kwh_used":5,"current_period_end":"2026-10-01T00:00:00Z"}}"#,
        &[
            ("", "credits", 25, at("2026-10-01T00:00:00Z")),
            ("", "balance", 0, None),
        ],
    );
    check(
        "xkiro",
        r#"{"plan_name":"Pro","windows":[{"kind":"5h","window_sec":18000,"used_pct":33.4,"resets_at":"2026-10-01T00:00:00Z"}],"wallet":{"available_usd":null}}"#,
        &[("", "18000", 33, at("2026-10-01T00:00:00Z"))],
    );
}

/// 看不懂的內容不會變成數字，也不會出現在訊息裡。
#[test]
fn unclear_content_is_not_a_number() {
    for service in SERVICES {
        let id = Connector::id(service);
        for body in [
            "{}",
            "[]",
            r#"{"data":null}"#,
            r#"{"error":"KEYSECRET"}"#,
            "KEYSECRET",
        ] {
            let text = read(id, body).expect_err(id);
            assert!(!text.contains("KEYSECRET"), "{id} {text}");
        }
    }
    // 以帳單付款：餘額不是 0，而是沒有餘額
    for (id, body) in [
        (
            "soniox",
            r#"{"available_balance_usd":"0","invoice_billing_enabled":true}"#,
        ),
        ("aiand", r#"{"balance":"42","currency":"eur"}"#),
    ] {
        assert_eq!(read(id, body).err().as_deref(), Some(keys::NO_DATA), "{id}");
    }
}

/// 每個服務只送一個 `GET` 到自己的主機，金鑰只放在標頭；網址裡沒有金鑰。
#[test]
fn a_key_is_only_sent_in_a_header_to_its_own_host() {
    for service in SERVICES {
        let id = Connector::id(service);
        let dir = Dir::new();
        keyed(&dir, id);
        let world = Script::new([reply(200, "{}")]);
        let _ = fetch_once(id, &world, &dir);
        let calls = world.calls();
        assert_eq!(calls.len(), 1, "{id}");
        assert_eq!(calls[0].body, "", "{id}");
        assert_eq!(Connector::hosts(service), [calls[0].host.as_str()], "{id}");
        assert!(!calls[0].path.contains("KEYSECRET"), "{id}");
        let carrying: Vec<_> = calls[0]
            .wire
            .iter()
            .filter(|(_, v)| v.contains(KEY))
            .collect();
        assert_eq!(carrying.len(), 1, "{id}");
        let agents = calls[0]
            .wire
            .iter()
            .filter(|(name, _)| name == "User-Agent");
        assert!(agents.into_iter().all(|(_, v)| v.starts_with("DeskKit/")));
    }
    let header = |id: &str| {
        let dir = Dir::new();
        keyed(&dir, id);
        let world = Script::new([reply(200, "{}")]);
        let _ = fetch_once(id, &world, &dir);
        let wire = world.calls()[0].wire.clone();
        wire.into_iter()
            .find(|(_, v)| v.contains(KEY))
            .expect("key")
    };
    let pair = |name: &str, value: String| (name.to_string(), value);
    assert_eq!(
        header("deepseek"),
        pair("Authorization", format!("Bearer {KEY}"))
    );
    assert_eq!(header("zai"), pair("Authorization", KEY.to_string()));
    assert_eq!(header("fal"), pair("Authorization", format!("Key {KEY}")));
    assert_eq!(header("elevenlabs"), pair("xi-api-key", KEY.to_string()));
}

/// 401 與 403 之後不再連線，但金鑰還在，等使用者更換或移除。
#[test]
fn a_refused_key_stops_until_it_is_replaced() {
    for status in [401, 403] {
        let dir = Dir::new();
        keyed(&dir, "deepseek");
        let world = Script::new([reply(status, KEY)]);
        for _ in 0..3 {
            assert!(matches!(
                fetch_once("deepseek", &world, &dir),
                FetchOutcome::SignedOut
            ));
        }
        assert_eq!(world.calls().len(), 1);
        assert_eq!(
            dir.load("deepseek").map(|s| (s.access == KEY, s.stopped)),
            Some((true, true))
        );
        // 更換之後重新開始
        keyed(&dir, "deepseek");
        let world = Script::new([reply(200, r#"{"balance_infos":[]}"#)]);
        let _ = fetch_once("deepseek", &world, &dir);
        world.assert_done();
    }
}

#[test]
fn a_rate_limit_keeps_the_key_and_waits() {
    let dir = Dir::new();
    keyed(&dir, "ollama");
    let backoff = Backoff::new();
    let world = Script::new([busy(429, 1_200)]);
    let start = Instant::now();
    let fetch = |at| fetch_with(connector("ollama"), &world, &dir.0, &backoff, at);
    assert!(matches!(fetch(start), FetchOutcome::Err(_)));
    let waiting = start + Duration::from_secs(1_190);
    assert!(matches!(fetch(waiting), FetchOutcome::Later));
    world.assert_done();
    assert!(dir.load("ollama").is_some_and(|s| !s.stopped));
}

/// 檢查的紀錄全程式共用一份。
static CHECKS: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(in crate::ai_login) fn checks() -> std::sync::MutexGuard<'static, ()> {
    CHECKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn check(dir: &Dir, id: &'static str, key: &str, world: &Script) -> (bool, Option<KeyState>) {
    let turn = key_check::start(id);
    let secret = SecretText::new(key.to_string());
    let found = key_check::check_with(world, turn, id, &secret, &dir.0);
    (found, key_check::current().map(|c| c.state))
}

fn refused(state: Option<KeyState>) -> String {
    match state {
        Some(KeyState::Refused(text)) => text,
        _ => String::new(),
    }
}

#[test]
fn a_key_is_kept_only_after_it_worked() {
    let _turn = checks();
    let dir = Dir::new();
    let good = r#"{"balance_infos":[{"currency":"USD","total_balance":"5"}]}"#;
    // 前後的空白與換行是複製時帶到的
    let world = Script::new([reply(200, good)]);
    let (found, _) = check(&dir, "deepseek", "  sk-first-KEYSECRET\r\n", &world);
    assert!(found);
    assert_eq!(world.calls()[0].bearer, "sk-first-KEYSECRET");
    let kept = |dir: &Dir| dir.load("deepseek").map(|s| s.access.clone());
    assert_eq!(kept(&dir).as_deref(), Some("sk-first-KEYSECRET"));
    // 新的金鑰被拒絕：原本的還在，說明裡沒有金鑰也沒有回應內容
    for (answer, says) in [
        (reply(401, "KEYSECRET"), "不接受這個金鑰"),
        (reply(403, "KEYSECRET"), "沒有讀取用量的權限"),
        (busy(429, 60), "過幾分鐘再試"),
        (reply(500, "KEYSECRET"), "現在連不到"),
        (lost(), "現在連不到"),
        (reply(200, "{}"), "沒有回報用量"),
    ] {
        let world = Script::new([answer]);
        let (found, state) = check(&dir, "deepseek", "sk-second-KEYSECRET", &world);
        let text = refused(state);
        assert!(!found && text.contains(says), "{text}");
        assert!(text.contains("DeepSeek") && !text.contains("KEYSECRET"));
        assert_eq!(kept(&dir).as_deref(), Some("sk-first-KEYSECRET"));
    }
    // 不可能是金鑰的內容不連網
    let none = Script::new([]);
    for bad in [
        "",
        "short",
        "Bearer sk-1234567890",
        "sk-一二三四五六七八",
        "sk-admin-1234567890",
    ] {
        let (found, state) = check(&dir, "deepseek", bad, &none);
        assert!(!found);
        assert!(!refused(state).contains("1234567890"));
    }
    let long = "k".repeat(513);
    assert!(!check(&dir, "deepseek", &long, &none).0);
    let (_, state) = check(&dir, "mimo", "sk-1234567890", &none);
    assert!(refused(state).contains("tp-"));
    assert_eq!(none.calls().len(), 0);
}

#[test]
fn a_cancelled_or_removed_check_saves_nothing() {
    let _turn = checks();
    let good = || reply(200, r#"{"balance":"1.00"}"#);
    // 檢查途中按了取消
    let dir = Dir::new();
    let mut world = Script::new([good()]);
    world.meanwhile = Some((0, Box::new(|| key_check::cancel("vercel"))));
    assert!(!check(&dir, "vercel", "vck_1234567890", &world).0);
    assert!(dir.load("vercel").is_none());
    // 檢查途中移除了這個服務
    let dir = Dir::new();
    let base = dir.0.clone();
    let mut world = Script::new([good()]);
    world.meanwhile = Some((
        0,
        Box::new(move || {
            sign_out_with(
                connector("vercel"),
                &Script::default(),
                &base,
                &Backoff::new(),
            )
            .expect("signed out");
        }),
    ));
    assert!(!check(&dir, "vercel", "vck_1234567890", &world).0);
    assert!(dir.load("vercel").is_none());
}

/// 資料夾裡只有加密過的內容：沒有任何檔案看得到金鑰；移除後連憑證檔都不在。
#[test]
fn no_file_contains_the_key() {
    fn files(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                files(&entry.path(), out);
            } else {
                out.push(entry.path());
            }
        }
    }
    let _turn = checks();
    let dir = Dir::new();
    let world = Script::new([reply(200, r#"{"balance":"1.00"}"#)]);
    let (found, _) = check(&dir, "vercel", KEY, &world);
    assert!(found);
    let mut all = Vec::new();
    files(&dir.0, &mut all);
    assert!(all.len() >= 2, "{all:?}");
    let wide: Vec<u8> = KEY.encode_utf16().flat_map(u16::to_le_bytes).collect();
    for file in &all {
        let bytes = std::fs::read(file).expect("file");
        for needle in [KEY.as_bytes(), &wide[..]] {
            assert!(
                !bytes.windows(needle.len()).any(|w| w == needle),
                "{file:?}"
            );
        }
    }
    // 交給小工具與診斷資料的內容
    let live = crate::ai_login::last_live_state(&dir.0).expect("live");
    assert!(live.contains("vercel;ok;;,balance,,,1.00,usd") && !live.contains(KEY));
    let shown = crate::ai_login::usage_line("vercel", &dir.0);
    assert_eq!(shown.as_deref(), Some("餘額 $1.00"));
    assert!(!crate::accounts::ai_diagnostics(&dir.0).contains(KEY));
    sign_out_with(
        connector("vercel"),
        &Script::default(),
        &dir.0,
        &Backoff::new(),
    )
    .expect("out");
    assert!(!dir.0.join("secrets").join("ai-vercel.bin").exists());
}

/// 卡片送出的登入動作不會為金鑰服務做任何事。
#[test]
fn key_services_never_open_a_browser() {
    for service in SERVICES {
        let world = Script::default();
        let dir = Dir::new();
        let result = sign_in_with(service, &world, &dir.0, &Backoff::new());
        assert!(result.is_err() && world.opened.borrow().is_empty());
        assert!(dir.load(Connector::id(service)).is_none());
    }
}

const PARALLEL_TOKENS: &str = r#"{"access_token":"access-SECRET","refresh_token":"refresh-SECRET","token_type":"Bearer","expires_in":600,"scope":"balance:read","org_id":"o"}"#;

#[test]
fn parallel_registers_itself_and_asks_for_the_balance_only() {
    let dir = Dir::new();
    let world = Script {
        issuer: Some("https://platform.parallel.ai/getServiceKeys".to_string()),
        ..Script::new([
            reply(201, r#"{"client_id":"deskkit-crimson-fox-a3f9"}"#),
            reply(200, PARALLEL_TOKENS),
        ])
    };
    sign_in_with(&Parallel, &world, &dir.0, &Backoff::new()).expect("signed in");
    let page = world.opened.borrow()[0].clone();
    assert!(page.starts_with("https://platform.parallel.ai/getServiceKeys/authorize?"));
    assert!(page.contains("scope=balance%3Aread") && page.contains("code_challenge_method=S256"));
    let saved = dir.load("parallel").expect("saved");
    assert_eq!(saved.client_id, "deskkit-crimson-fox-a3f9");
    // 不是這個服務的回呼、範圍比較大的權杖都不使用
    for (issuer, scope) in [
        (None, "balance:read"),
        (Some(()), "balance:read balance:add"),
    ] {
        let dir = Dir::new();
        let tokens = PARALLEL_TOKENS.replace("balance:read", scope);
        let world = Script {
            issuer: issuer.map(|()| "https://platform.parallel.ai/getServiceKeys".to_string()),
            ..Script::new([reply(201, r#"{"client_id":"a-b"}"#), reply(200, &tokens)])
        };
        assert!(sign_in_with(&Parallel, &world, &dir.0, &Backoff::new()).is_err());
        assert!(dir.load("parallel").is_none());
    }
    let prepaid = r#"{"org_id":"o","credit_balance_cents":1234,"will_invoice":false}"#;
    let window = usage("parallel", prepaid).map(|s| s.quotas[0].window);
    let wanted = Window::Balance {
        hundredths: 1_234,
        unit: Unit::Usd,
    };
    assert_eq!(window, Ok(wanted));
    let invoiced = r#"{"org_id":"o","credit_balance_cents":0,"will_invoice":true}"#;
    assert_eq!(
        usage("parallel", invoiced).err().as_deref(),
        Some(keys::NO_DATA)
    );
}

/// `OpenRouter` 的一般金鑰讀取帳戶點數會收到 403：改看金鑰自己的預算，並說清楚。
#[test]
fn openrouter_falls_back_to_the_key_itself() {
    let read = |own: &str| {
        let dir = Dir::new();
        let saved = OpenRouterCredential {
            api_key: ACCESS.to_string(),
        };
        save_credential(&dir.0, "ai-openrouter", &saved).expect("save");
        let world = Script::new([reply(403, "{}"), reply(200, own)]);
        let backoff = Backoff::new();
        let outcome = fetch_with(&OpenRouter, &world, &dir.0, &backoff, Instant::now());
        world.assert_done();
        assert!(load_credential::<OpenRouterCredential>(&dir.0, "ai-openrouter").is_some());
        outcome
    };
    let own = r#"{"data":{"limit":20,"limit_remaining":15,"limit_reset":"monthly","usage":5}}"#;
    let snapshot = match read(own) {
        FetchOutcome::Ok(snapshot) => Some(snapshot),
        _ => None,
    };
    let snapshot = snapshot.expect("the key has its own limit");
    assert_eq!(snapshot.plan.as_deref(), Some("金鑰預算"));
    assert_eq!(rows(&snapshot), [("", "credits".to_string(), 25, None)]);
    let text = match read(r#"{"data":{"limit":null,"limit_remaining":null}}"#) {
        FetchOutcome::Err(text) => text,
        _ => String::new(),
    };
    assert_eq!(text, "OpenRouter 不讓這把金鑰讀取帳戶點數");
}
