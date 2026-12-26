//! 以官方文件與官方程式原始碼中的回應格式測試；不連網、不開瀏覽器。

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use super::antigravity::Antigravity;
use super::claude::Claude;
use super::codex::Codex;
use super::openrouter::OpenRouter;
use super::*;
use crate::ai_login::{
    ClaudeCredential, CodexCredential, GeminiCredential, OpenRouterCredential, load_credential,
    save_credential,
};

#[path = "keys_tests.rs"]
pub(super) mod keys_tests;

const NOW: i64 = 1_797_000_000;
/// 測試用的假權杖；任何訊息都不應出現它們。
const ACCESS: &str = "access-SECRET";
const REFRESH: &str = "refresh-SECRET";

/// 送出過的請求。
#[derive(Debug, Clone)]
struct Sent {
    host: String,
    path: String,
    body: String,
    bearer: String,
    headers: Vec<(String, String)>,
    /// 實際送出的全部標頭
    wire: Vec<(String, String)>,
}

#[derive(Default)]
struct Script {
    replies: RefCell<VecDeque<Result<Reply, Lost>>>,
    sent: RefCell<Vec<Sent>>,
    opened: RefCell<Vec<String>>,
    codes: RefCell<Vec<(String, bool)>>,
    pauses: RefCell<Vec<u64>>,
    randoms: Cell<u32>,
    issuer: Option<String>,
    cancelled: bool,
    /// 送出第幾個請求（從 0 起算）時插入的動作：回應送達之前執行
    meanwhile: Option<(usize, Box<dyn Fn()>)>,
    /// 監聽時指定的連接埠
    ports: Rc<RefCell<Vec<Option<u16>>>>,
}

#[allow(clippy::unnecessary_wraps)] // 與 `lost` 排在同一個清單裡
fn reply(status: u32, body: &str) -> Result<Reply, Lost> {
    Ok(Reply {
        status,
        body: body.to_string(),
        wait: None,
    })
}

/// 附上 `Retry-After` 的回應。
#[allow(clippy::unnecessary_wraps)] // 同上
fn busy(status: u32, seconds: u64) -> Result<Reply, Lost> {
    Ok(Reply {
        status,
        body: String::new(),
        wait: Some(Duration::from_secs(seconds)),
    })
}

fn lost() -> Result<Reply, Lost> {
    Err(Lost {
        text: "接收回應失敗".to_string(),
        unsent: false,
    })
}

impl Script {
    fn new(replies: impl IntoIterator<Item = Result<Reply, Lost>>) -> Self {
        Self {
            replies: RefCell::new(replies.into_iter().collect()),
            ..Self::default()
        }
    }

    fn calls(&self) -> Vec<Sent> {
        self.sent.borrow().clone()
    }

    fn paths(&self) -> Vec<String> {
        self.calls()
            .iter()
            .map(|c| format!("{}{}", c.host, c.path))
            .collect()
    }

    /// 全部的假回應都用掉了：沒有少送也沒有多送。
    fn assert_done(&self) {
        assert!(self.replies.borrow().is_empty());
    }
}

struct Ready {
    issuer: Option<String>,
}

impl Listener for Ready {
    fn port(&self) -> u16 {
        50_123
    }

    fn wait(self: Box<Self>, path: &str, state: &str) -> Result<Grant, String> {
        assert!(path.starts_with('/') && !state.is_empty());
        Ok(Grant {
            code: "the-code".to_string(),
            issuer: self.issuer.clone(),
        })
    }
}

impl World for Script {
    fn send(&self, call: &Call<'_>, hosts: &[&str]) -> Result<Reply, Lost> {
        assert!(hosts.contains(&call.host));
        let body = match call.body {
            Body::None => String::new(),
            Body::Form(fields) => form_encode(fields),
            Body::Json(value) => value.to_string(),
        };
        let pair = |(k, v): &(&str, &str)| ((*k).to_string(), (*v).to_string());
        let bearer = format!("Bearer {}", call.bearer);
        let (sent_body, wire) = wire(call, &bearer);
        assert_eq!(sent_body.unwrap_or_default(), body);
        if let Some((at, act)) = &self.meanwhile {
            if *at == self.sent.borrow().len() {
                act();
            }
        }
        self.sent.borrow_mut().push(Sent {
            host: call.host.to_string(),
            path: call.path.to_string(),
            body,
            bearer: call.bearer.to_string(),
            headers: call.headers.iter().map(pair).collect(),
            wire: wire.iter().map(pair).collect(),
        });
        self.replies
            .borrow_mut()
            .pop_front()
            .expect("a prepared reply")
    }

    fn browse(&self, url: &str) -> Result<(), String> {
        self.opened.borrow_mut().push(url.to_string());
        Ok(())
    }

    fn show_code(&self, code: &str, prefilled: bool) {
        self.codes.borrow_mut().push((code.to_string(), prefilled));
    }

    fn pause(&self, wait: Duration) -> Result<(), String> {
        self.pauses.borrow_mut().push(wait.as_secs());
        if self.cancelled {
            return Err(LOGIN_CANCELLED.to_string());
        }
        Ok(())
    }

    fn now(&self) -> i64 {
        NOW
    }

    fn random(&self, _bytes: usize) -> Result<String, String> {
        self.randoms.set(self.randoms.get() + 1);
        Ok(format!("random{}", self.randoms.get()))
    }

    fn listen(&self, port: Option<u16>) -> Result<Box<dyn Listener>, String> {
        self.ports.borrow_mut().push(port);
        Ok(Box::new(Ready {
            issuer: self.issuer.clone(),
        }))
    }
}

/// 各測試自己的資料目錄，結束時刪除。
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "deskkit-ai-connector-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).expect("temp dir");
        Self(path)
    }

    fn save(&self, id: &str, session: &Session) {
        save_credential(&self.0, &format!("ai-{id}"), session).expect("save");
    }

    fn load(&self, id: &str) -> Option<Session> {
        load_credential(&self.0, &format!("ai-{id}"))
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn connector(id: &str) -> &'static dyn Connector {
    find(id).expect("connector")
}

fn session() -> Session {
    Session {
        access: ACCESS.to_string(),
        refresh: REFRESH.to_string(),
        expires_at: NOW + 3600,
        client_id: "https://uts.kiloapps.io/oauth/dcr/abc".to_string(),
        org: "org_1".to_string(),
        workspace: "ws_1".to_string(),
        stopped: false,
    }
}

fn fetch_once(id: &str, world: &Script, dir: &Dir) -> FetchOutcome {
    fetch_with(
        connector(id),
        world,
        &dir.0,
        &Backoff::new(),
        Instant::now(),
    )
}

/// 已登入時以一個回應讀取用量。
fn usage(id: &str, body: &str) -> Result<UsageSnapshot, String> {
    let dir = Dir::new();
    dir.save(id, &session());
    let world = Script::new([reply(200, body)]);
    match fetch_once(id, &world, &dir) {
        FetchOutcome::Ok(snapshot) => Ok(snapshot),
        FetchOutcome::Err(text) => Err(text),
        FetchOutcome::SignedOut => Err("signed out".to_string()),
        FetchOutcome::Later => Err("later".to_string()),
    }
}

/// 額度整理成（群組、時段、已用、重置）。
fn rows(snapshot: &UsageSnapshot) -> Vec<(&str, String, u8, Option<u64>)> {
    snapshot
        .quotas
        .iter()
        .map(|q| (q.group.as_str(), q.window.token(), q.used, q.reset))
        .collect()
}

const KIMI_USAGE: &str = r#"{"goods_version":2,"usages":{
    "limit_5h":{"used_ratio":0.3,"reset_time":"2026-09-11T18:00:00Z"},
    "limit_7d":{"used_ratio":"0.2","reset_time":"2026-09-17T00:00:00Z"},
    "limit_month_total":{"used_ratio":0.4,"reset_time":"2026-10-01T00:00:00Z"},
    "limit_month_code":{"used_ratio":0.25,"reset_time":"2026-10-01T00:00:00Z"}}}"#;
const OPENCODE_USAGE: &str = r#"{"usage":{
    "rolling":{"status":"ok","percent":42,"resetsAt":"2026-10-24T17:00:00.000Z"},
    "weekly":{"status":"ok","percent":18,"resetsAt":"2026-10-24T17:00:00.000Z"},
    "monthly":{"status":"rate-limited","percent":100,"resetsAt":"2026-10-24T17:00:00.000Z"}}}"#;
const MISTRAL_USAGE: &str = r#"{"api_budget":{"usage_percentage":1},"vibe_budget":{
    "currency":"EUR","initial_budget":300,"reset_at":"2026-08-01T00:00:00Z","usage_percentage":42.5,
    "windows":[
      {"name":"month","usage_percentage":42.5,"resets_at":"2026-08-01T00:00:00Z","amount":300},
      {"name":"week","usage_percentage":"40","resets_at":"2026-07-14T09:00:00Z"},
      {"name":"5h","usage_percentage":0,"resets_at":null},
      {"name":"fortnight","usage_percentage":7}]}}"#;
const MINIMAX_USAGE: &str = r#"{"base_resp":{"status_code":0,"status_msg":"success"},"model_remains":[
    {"model_name":"general","start_time":1776355200000,"end_time":1776373200000,
     "current_interval_total_count":0,"current_interval_usage_count":0,
     "current_interval_remaining_percent":94,"current_weekly_remaining_percent":98,
     "weekly_end_time":1776614400000,"weekly_boost_permille":1500},
    {"model_name":"video","start_time":1776355200000,"end_time":1776441600000,
     "current_interval_remaining_percent":100,"current_weekly_remaining_percent":100,
     "current_interval_status":3,"current_weekly_status":3,"weekly_end_time":1776614400000}]}"#;

#[test]
fn documented_usage_shapes_become_quotas() {
    let kimi = usage("kimi", KIMI_USAGE).expect("kimi");
    let at = |text: &str| parse_iso8601_unix(text);
    assert_eq!(
        rows(&kimi),
        [
            ("", "18000".into(), 30, at("2026-09-11T18:00:00Z")),
            ("", "604800".into(), 20, at("2026-09-17T00:00:00Z")),
            ("", "2592000".into(), 40, at("2026-10-01T00:00:00Z")),
        ]
    );
    let reset = at("2026-10-24T17:00:00Z");
    let opencode = usage("opencode", OPENCODE_USAGE).expect("opencode");
    assert_eq!(
        rows(&opencode),
        [
            ("", "rolling".into(), 42, reset),
            ("", "604800".into(), 18, reset),
            ("", "2592000".into(), 100, reset),
        ]
    );
    let mistral = usage("mistral", MISTRAL_USAGE).expect("mistral");
    assert_eq!(
        rows(&mistral),
        [
            ("", "18000".into(), 0, None),
            ("", "604800".into(), 40, at("2026-07-14T09:00:00Z")),
            ("", "2592000".into(), 43, at("2026-08-01T00:00:00Z")),
        ]
    );
    // 沒有時段明細時只有整個月
    let month = usage(
        "mistral",
        r#"{"vibe_budget":{"usage_percentage":"42.5","reset_at":"2026-08-01T00:00:00Z"}}"#,
    );
    assert_eq!(month.map(|m| m.quotas.len()), Ok(1));
    // 目前方案沒有的項目不列；剩一組時不寫群組名稱
    let minimax = usage("minimax", MINIMAX_USAGE).expect("minimax");
    assert_eq!(
        rows(&minimax),
        [
            ("", "18000".into(), 6, Some(1_776_373_200)),
            ("", "604800".into(), 2, Some(1_776_614_400)),
        ]
    );
}

#[test]
fn balances_have_an_amount_and_no_percentage() {
    let amount = |id: &str, body: &str| usage(id, body).map(|s| s.quotas[0].window);
    let dollars = |hundredths| {
        Ok(Window::Balance {
            hundredths,
            unit: Unit::Usd,
        })
    };
    let credits = r#"{"balanceUsd":1.999,"billingMode":"prepaid","balances":[]}"#;
    assert_eq!(amount("huggingface", credits), dollars(199));
    assert_eq!(
        amount("huggingface", r#"{"balanceUsd":19.99}"#),
        dollars(1999)
    );
    let profile = r#"{"account":{"id":"a","name":"n","email":"someone@example.com"},
        "organization":null,"balance":{"credits":14.25,"isDepleted":false}}"#;
    assert_eq!(amount("kilo", profile), dollars(1425));
    assert_eq!(
        amount("poe", r#"{"current_point_balance":1500}"#),
        Ok(Window::Balance {
            hundredths: 150_000,
            unit: Unit::Points,
        })
    );
}

/// 缺欄位、型別不對、超出範圍或惡意的內容：不顯示，也不猜。
#[test]
fn unusable_content_is_never_turned_into_a_number() {
    let huge = format!(r#"{{"usages":{{"limit_5h":"{}"}}}}"#, "x".repeat(10_000));
    for id in CONNECTORS.map(Connector::id) {
        for body in [
            "",
            "<html>login</html>",
            "null",
            "[]",
            "{}",
            r#"{"usages":{"limit_5h":{"used_ratio":null}}}"#,
            r#"{"usage":{"rolling":{"percent":"NaN"}}}"#,
            r#"{"vibe_budget":null}"#,
            r#"{"vibe_budget":{"windows":[{"name":"5h"}]}}"#,
            r#"{"base_resp":{"status_code":1004,"status_msg":"x"},"model_remains":[
                {"model_name":"general","current_interval_remaining_percent":50}]}"#,
            r#"{"balanceUsd":-1,"balance":{"credits":1e300},"current_point_balance":"inf"}"#,
            huge.as_str(),
        ] {
            assert!(usage(id, body).is_err(), "{id}: {body:.80}");
        }
    }
    // 只有次數沒有百分比：新舊回應的意義相反，無法確定
    let counts = r#"{"base_resp":{"status_code":0},"model_remains":[{"model_name":"MiniMax-M*",
        "current_interval_total_count":1500,"current_interval_usage_count":228}]}"#;
    assert!(usage("minimax", counts).is_err());
    // 超過 100 的比例壓回上限，名稱裡的分隔符號會被清掉
    let over = usage("kimi", r#"{"usages":{"limit_5h":{"used_ratio":7}}}"#).expect("kimi");
    assert_eq!(over.quotas[0].used, 100);
    let named = r#"{"base_resp":{"status_code":0},"model_remains":[
        {"model_name":"a|b;c,d","current_interval_remaining_percent":50},
        {"model_name":"video","current_interval_remaining_percent":10}]}"#;
    let named = usage("minimax", named).expect("minimax");
    assert_eq!(named.quotas[0].group, "a b c d");
    assert_eq!(named.quotas[0].window, Window::Unknown);
}

/// 用量請求只送權杖與服務要求的組織標頭；沒有其他程式的版本或裝置標頭。
#[test]
fn usage_requests_carry_only_the_token_and_the_workspace() {
    for (id, path, body, headers) in [
        ("kimi", "api.kimi.com/coding/v1/usages", KIMI_USAGE, &[][..]),
        (
            "opencode",
            "opencode.ai/zen/go/v1/usage",
            OPENCODE_USAGE,
            &[("x-opencode-org-id", "org_1")],
        ),
        (
            "mistral",
            "api.mistral.ai/v1/billing/budget",
            MISTRAL_USAGE,
            &[
                ("x-external-organization-id", "org_1"),
                ("x-external-workspace-id", "ws_1"),
            ],
        ),
        (
            "minimax",
            "api.minimax.io/v1/token_plan/remains",
            MINIMAX_USAGE,
            &[],
        ),
    ] {
        let dir = Dir::new();
        dir.save(id, &session());
        let world = Script::new([reply(200, body)]);
        assert!(matches!(fetch_once(id, &world, &dir), FetchOutcome::Ok(_)));
        assert_eq!(world.paths(), [path]);
        let sent = &world.calls()[0];
        assert_eq!((sent.bearer.as_str(), sent.body.as_str()), (ACCESS, ""));
        let own: Vec<(&str, &str)> = sent
            .headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(own, headers);
    }
}

/// 裝置授權：等待、放慢、開啟的網址、顯示的代碼與保存的內容。
#[test]
fn device_sign_in_waits_until_the_user_agrees() {
    let device = r#"{"device_code":"dev","user_code":"WDJB-MJHT","interval":5,"expires_in":600,
        "verification_uri":"https://auth.kimi.com/verify",
        "verification_uri_complete":"https://auth.kimi.com/verify?user_code=WDJB-MJHT"}"#;
    let granted = r#"{"access_token":"access-SECRET","refresh_token":"refresh-SECRET","expires_in":900,
        "token_type":"Bearer"}"#;
    let world = Script::new([
        reply(200, device),
        reply(400, r#"{"error":"authorization_pending"}"#),
        reply(400, r#"{"error":"slow_down"}"#),
        lost(),
        reply(503, ""),
        reply(200, granted),
    ]);
    let dir = Dir::new();
    let backoff = Backoff::new();
    assert_eq!(
        sign_in_with(connector("kimi"), &world, &dir.0, &backoff),
        Ok(())
    );
    world.assert_done();
    assert_eq!(*world.pauses.borrow(), [5, 5, 10, 15, 20]);
    assert_eq!(
        *world.opened.borrow(),
        ["https://auth.kimi.com/verify?user_code=WDJB-MJHT"]
    );
    assert_eq!(*world.codes.borrow(), [("WDJB-MJHT".to_string(), true)]);
    let calls = world.calls();
    assert_eq!(
        calls[0].body,
        "client_id=17e5f671-d194-4dfb-9706-5516cb48c098"
    );
    assert!(
        calls
            .iter()
            .all(|c| c.headers.is_empty() && c.bearer.is_empty())
    );
    let saved = dir.load("kimi").expect("saved");
    assert_eq!(saved.expires_at, NOW + 900);
    // 落地的檔案看不到權杖
    let raw = std::fs::read(dir.0.join("secrets/ai-kimi.bin")).expect("file");
    assert!(!String::from_utf8_lossy(&raw).contains("SECRET"));
}

#[test]
fn device_sign_in_stops_on_refusal_expiry_and_cancel() {
    let device = |complete: &str| {
        format!(
            r#"{{"device_code":"dev","user_code":"AB","interval":5,"expires_in":12,
            "verification_uri_complete":"{complete}"}}"#
        )
    };
    let ok = device("https://www.kimi.com/device?c=AB");
    let run = |replies: Vec<Result<Reply, Lost>>, cancelled: bool| {
        let world = Script {
            cancelled,
            ..Script::new(replies)
        };
        let dir = Dir::new();
        let result = sign_in_with(connector("kimi"), &world, &dir.0, &Backoff::new());
        assert!(dir.load("kimi").is_none());
        (result.expect_err("no sign-in"), world)
    };
    let error = |code: &str| reply(400, &format!(r#"{{"error":"{code}"}}"#));
    let (text, _) = run(vec![reply(200, &ok), error("access_denied")], false);
    assert!(text.contains("拒絕"));
    let (text, _) = run(vec![reply(200, &ok), error("expired_token")], false);
    assert!(text.contains("過期"));
    // 超過伺服器給的期限就停止
    let pending = || error("authorization_pending");
    let (text, world) = run(vec![reply(200, &ok), pending(), pending()], false);
    assert!(text.contains("逾時"));
    world.assert_done();
    let (text, world) = run(vec![reply(200, &ok)], true);
    assert_eq!(text, LOGIN_CANCELLED);
    assert_eq!(world.calls().len(), 1);
    // 不屬於這個服務或不是 HTTPS 的頁面不會打開
    for url in [
        "https://evil.example/kimi.com",
        "https://notkimi.com/x",
        "http://auth.kimi.com/x",
        "https://user@auth.kimi.com/x",
        "file:///c:/x",
        "https://127.0.0.1/x",
    ] {
        let (_, world) = run(vec![reply(200, &device(url))], false);
        assert!(world.opened.borrow().is_empty(), "{url}");
    }
}

/// OpenCode：JSON 請求、相對的授權頁、工作區取自授權結果。
#[test]
fn opencode_uses_the_workspace_chosen_in_the_browser() {
    let world = Script::new([
        reply(
            200,
            r#"{"device_code":"dev","user_code":"AB-CD","expires_in":600,"interval":1,
                "verification_uri_complete":"/console/device?user_code=AB-CD"}"#,
        ),
        reply(
            200,
            r#"{"access_token":"a","refresh_token":"r","expires_in":60,"org_id":"wrk_9"}"#,
        ),
    ]);
    let dir = Dir::new();
    sign_in_with(connector("opencode"), &world, &dir.0, &Backoff::new()).expect("sign in");
    assert_eq!(
        *world.opened.borrow(),
        ["https://opencode.ai/console/device?user_code=AB-CD"]
    );
    assert_eq!(
        world.paths(),
        [
            "opencode.ai/console/auth/device/code",
            "opencode.ai/console/auth/device/token"
        ]
    );
    let first: Value = serde_json::from_str(&world.calls()[0].body).expect("json");
    assert_eq!(
        first,
        serde_json::json!({"client_id":"opencode-cli","supports_org_scope":true})
    );
    assert_eq!(dir.load("opencode").expect("saved").org, "wrk_9");
}

/// 沒有選工作區時依名稱取第一個，並記住；不安全的識別碼不會放進標頭。
#[test]
fn a_missing_workspace_is_looked_up_once() {
    let dir = Dir::new();
    dir.save(
        "opencode",
        &Session {
            org: String::new(),
            ..session()
        },
    );
    let orgs = r#"[{"id":"wrk_b","name":"Beta"},{"id":"bad\r\nX: 1","name":"Aaa"},
        {"id":"wrk_a","name":"Alpha"}]"#;
    let world = Script::new([
        reply(200, orgs),
        reply(200, OPENCODE_USAGE),
        reply(200, OPENCODE_USAGE),
    ]);
    for _ in 0..2 {
        assert!(matches!(
            fetch_once("opencode", &world, &dir),
            FetchOutcome::Ok(_)
        ));
    }
    world.assert_done();
    assert_eq!(world.calls()[2].headers[0].1, "wrk_a");

    dir.save(
        "mistral",
        &Session {
            org: String::new(),
            workspace: String::new(),
            ..session()
        },
    );
    let list = r#"{"workspaces":[{"id":"w1","organization_id":"o1","name":"Default"}]}"#;
    let world = Script::new([reply(200, list), reply(200, MISTRAL_USAGE)]);
    assert!(matches!(
        fetch_once("mistral", &world, &dir),
        FetchOutcome::Ok(_)
    ));
    let saved = dir.load("mistral").expect("saved");
    assert_eq!((saved.org.as_str(), saved.workspace.as_str()), ("o1", "w1"));
    // 沒有工作區：不送出用量請求
    dir.save(
        "mistral",
        &Session {
            org: String::new(),
            ..session()
        },
    );
    let world = Script::new([reply(200, r#"{"workspaces":[]}"#)]);
    assert!(matches!(
        fetch_once("mistral", &world, &dir),
        FetchOutcome::Err(_)
    ));
}

const MISTRAL_CONFIG: &str = r#"{"issuer":"https://auth.mistral.ai",
    "authorization_endpoint":"https://auth.mistral.ai/oauth2/auth",
    "token_endpoint":"https://auth.mistral.ai/oauth2/token",
    "revocation_endpoint":"https://auth.mistral.ai/oauth2/revoke"}"#;

fn id_token(claims: &str) -> String {
    format!(
        "e30.{}.sig",
        super::super::base64url_encode(claims.as_bytes())
    )
}

fn mistral_tokens(claims: &str) -> String {
    format!(
        r#"{{"access_token":"other","refresh_token":"r2","expires_in":300,"id_token":"{}"}}"#,
        id_token(claims)
    )
}

#[test]
fn mistral_signs_in_on_the_registered_port_with_the_smallest_scope() {
    // 亂數依序是 verifier、state、nonce
    let claims = r#"{"iss":"https://auth.mistral.ai","nonce":"random3","exp":1797001000}"#;
    let world = Script::new([
        reply(200, MISTRAL_CONFIG),
        reply(200, &mistral_tokens(claims)),
    ]);
    let dir = Dir::new();
    sign_in_with(connector("mistral"), &world, &dir.0, &Backoff::new()).expect("sign in");
    assert_eq!(*world.ports.borrow(), [Some(8766)]);
    let url = world.opened.borrow()[0].clone();
    assert!(url.starts_with("https://auth.mistral.ai/oauth2/auth?response_type=code&"));
    for part in [
        "scope=openid%20offline_access&",
        "code_challenge_method=S256",
        "state=random2&",
        "nonce=random3&",
        "audience=https%3A%2F%2Fapi.mistral.ai",
    ] {
        assert!(url.contains(part), "{part}");
    }
    assert!(!url.contains("email"));
    let saved = dir.load("mistral").expect("saved");
    assert_eq!(saved.access, id_token(claims));
    assert_eq!(saved.expires_at, 1_797_001_000);

    // 別次登入的權杖、別的簽發者、不在簽發者主機上的端點：都拒絕
    for claims in [
        r#"{"iss":"https://auth.mistral.ai","nonce":"other","exp":1797001000}"#,
        r#"{"iss":"https://evil.example","nonce":"random3","exp":1797001000}"#,
        r#"{"iss":"https://auth.mistral.ai","nonce":"random3"}"#,
    ] {
        let world = Script::new([
            reply(200, MISTRAL_CONFIG),
            reply(200, &mistral_tokens(claims)),
        ]);
        let dir = Dir::new();
        assert!(sign_in_with(connector("mistral"), &world, &dir.0, &Backoff::new()).is_err());
        assert!(dir.load("mistral").is_none());
    }
    for from in [
        "https://auth.mistral.ai/oauth2/token",
        "https://auth.mistral.ai\"",
    ] {
        let config = MISTRAL_CONFIG.replace(from, "https://auth.mistral.ai.evil.example/x\"");
        let world = Script::new([reply(200, &config)]);
        assert!(
            sign_in_with(connector("mistral"), &world, &Dir::new().0, &Backoff::new()).is_err()
        );
        assert!(world.opened.borrow().is_empty());
    }
}

/// MiniMax：毫秒、絕對時間、`status`，以及回應的 `state` 必須相符。
#[test]
fn minimax_follows_its_own_device_flow() {
    let start = |state: &str| {
        format!(
            r#"{{"user_code":"TEST-CODE","verification_uri":"https://platform.minimax.io/device",
            "expired_in":{},"interval":3000,"state":"{state}"}}"#,
            (NOW + 600) * 1000
        )
    };
    let granted = format!(
        r#"{{"status":"success","access_token":"a","refresh_token":"r","expired_in":{}}}"#,
        (NOW + 86_400) * 1000
    );
    let world = Script::new([
        reply(200, &start("random2")),
        reply(200, r#"{"status":"pending"}"#),
        reply(200, &granted),
    ]);
    let dir = Dir::new();
    sign_in_with(connector("minimax"), &world, &dir.0, &Backoff::new()).expect("sign in");
    world.assert_done();
    assert_eq!(*world.pauses.borrow(), [3, 3]);
    assert_eq!(*world.codes.borrow(), [("TEST-CODE".to_string(), false)]);
    assert!(world.calls()[0].body.contains("scope=coding_plan&"));
    assert!(
        world.calls()[1]
            .body
            .contains("user_code=TEST-CODE&code_verifier=random1")
    );
    assert_eq!(dir.load("minimax").expect("saved").expires_at, NOW + 86_400);

    let world = Script::new([reply(200, &start("someone-else"))]);
    assert!(sign_in_with(connector("minimax"), &world, &Dir::new().0, &Backoff::new()).is_err());
    assert!(world.opened.borrow().is_empty());
}

const KILO_TOKENS: &str = r#"{"access_token":"access-SECRET","token_type":"Bearer","expires_in":600,
    "scope":"kilo-gateway:profile.read","issued_tokens":[],"refresh_token":"next-SECRET",
    "refresh_token_expires_in":2592000}"#;

#[test]
fn kilo_registers_itself_and_checks_the_issuer() {
    let registered = r#"{"client_id":"https://uts.kiloapps.io/oauth/dcr/0a1b"}"#;
    let run = |issuer: Option<&str>, registered: &str| {
        let world = Script {
            issuer: issuer.map(str::to_string),
            ..Script::new([reply(201, registered), reply(200, KILO_TOKENS)])
        };
        let dir = Dir::new();
        let result = sign_in_with(connector("kilo"), &world, &dir.0, &Backoff::new());
        (result, world, dir.load("kilo"))
    };
    let (result, world, saved) = run(Some("https://uts.kiloapps.io"), registered);
    assert_eq!(result, Ok(()));
    let body: Value = serde_json::from_str(&world.calls()[0].body).expect("json");
    assert_eq!(body["client_name"], "DeskKit");
    assert_eq!(body["redirect_uris"][0], "http://127.0.0.1:50123/callback");
    assert_eq!(body["token_endpoint_auth_method"], "none");
    let url = world.opened.borrow()[0].clone();
    assert!(url.contains("scope=kilo-gateway%3Aprofile.read&"));
    assert!(!url.contains("inference"));
    assert_eq!(
        saved.expect("saved").client_id,
        "https://uts.kiloapps.io/oauth/dcr/0a1b"
    );
    for issuer in [None, Some("https://evil.example")] {
        let (result, world, saved) = run(issuer, registered);
        assert!(result.is_err() && saved.is_none());
        // 授權碼沒有送出
        assert_eq!(world.calls().len(), 1);
    }
    let (result, world, _) = run(None, r#"{"client_id":"https://evil.example/x"}"#);
    assert!(result.is_err() && world.opened.borrow().is_empty());
}

/// 自己登錄的用戶端：沒有內建識別碼的版本不能登入，也不會連線。
#[test]
fn services_without_a_built_in_client_do_not_start() {
    let world = Script::default();
    let missing = [
        (
            "huggingface",
            deskkit_common::ai_providers::HUGGINGFACE_CLIENT_ID,
        ),
        ("poe", deskkit_common::ai_providers::POE_CLIENT_ID),
    ];
    for (id, built_in) in missing {
        if built_in.is_none() {
            let result = sign_in_with(connector(id), &world, &Dir::new().0, &Backoff::new());
            assert!(result.is_err());
        }
    }
    assert!(world.calls().is_empty() && world.opened.borrow().is_empty());
}

#[test]
fn registered_clients_ask_for_one_scope_only() {
    let world = Script::new([
        reply(
            200,
            r#"{"device_code":"d","user_code":"HF12","verification_uri":"https://huggingface.co/device",
                "expires_in":600,"interval":5}"#,
        ),
        reply(200, r#"{"access_token":"a","expires_in":28800}"#),
    ]);
    let hf = huggingface::sign_in(&Link::new(&world, connector("huggingface")), "own-id");
    let hf = hf.expect("hf");
    assert_eq!((hf.client_id.as_str(), hf.refresh.as_str()), ("own-id", ""));
    assert_eq!(world.calls()[0].body, "client_id=own-id&scope=read-billing");
    assert_eq!(*world.codes.borrow(), [("HF12".to_string(), false)]);

    let world = Script::new([reply(
        200,
        r#"{"api_key":"key-SECRET","api_key_expires_in":null}"#,
    )]);
    let poe = poe::sign_in(&Link::new(&world, connector("poe")), "own-id").expect("poe");
    assert_eq!(poe.expires_at, 0);
    let url = world.opened.borrow()[0].clone();
    assert!(url.starts_with("https://poe.com/oauth/authorize?client_id=own-id&"));
    assert!(url.contains("redirect_uri=http%3A%2F%2Flocalhost%3A50123%2Fcallback&"));
    assert!(url.contains("scope=apikey%3Acreate&"));
}

/// 快到期時先更新；更新後的權杖先保存才使用。
#[test]
fn tokens_are_renewed_and_saved_before_use() {
    let expiring = Session {
        expires_at: NOW + 10,
        ..session()
    };
    let standard =
        r#"{"access_token":"new-SECRET","refresh_token":"next-SECRET","expires_in":3600}"#;
    let minimax = r#"{"status":"success","access_token":"new-SECRET","refresh_token":"next-SECRET",
        "expired_in":1797003600000}"#;
    for (id, tokens, body) in [
        ("kimi", standard, KIMI_USAGE),
        ("opencode", standard, OPENCODE_USAGE),
        ("huggingface", standard, r#"{"balanceUsd":2}"#),
        ("minimax", minimax, MINIMAX_USAGE),
        ("kilo", KILO_TOKENS, r#"{"balance":{"credits":1}}"#),
    ] {
        let dir = Dir::new();
        dir.save(id, &expiring);
        let world = Script::new([reply(200, tokens), reply(200, body)]);
        assert!(
            matches!(fetch_once(id, &world, &dir), FetchOutcome::Ok(_)),
            "{id}"
        );
        world.assert_done();
        assert!(world.calls()[0].body.contains(REFRESH), "{id}");
        let saved = dir.load(id).expect("saved");
        assert_eq!(saved.refresh, "next-SECRET", "{id}");
        assert_eq!(world.calls()[1].bearer, saved.access, "{id}");
        assert!(saved.expires_at > NOW + 500, "{id}");
        assert_eq!(saved.org, "org_1");
    }
    // Mistral 用的是 ID 權杖；回應沒有附上時不使用存取權杖頂替
    let dir = Dir::new();
    dir.save("mistral", &expiring);
    let claims = r#"{"iss":"https://auth.mistral.ai","exp":1797003600}"#;
    let world = Script::new([
        reply(200, MISTRAL_CONFIG),
        reply(200, &mistral_tokens(claims)),
        reply(200, MISTRAL_USAGE),
    ]);
    assert!(matches!(
        fetch_once("mistral", &world, &dir),
        FetchOutcome::Ok(_)
    ));
    assert_eq!(world.calls()[2].bearer, id_token(claims));
    dir.save("mistral", &expiring);
    let world = Script::new([reply(200, MISTRAL_CONFIG), reply(200, standard)]);
    assert!(matches!(
        fetch_once("mistral", &world, &dir),
        FetchOutcome::Err(_)
    ));
}

/// 401 只更新一次；仍被拒絕、更新權杖已作廢或沒有更新權杖時登出並刪除本機權杖。
#[test]
fn revoked_sign_ins_are_removed() {
    let fresh = r#"{"access_token":"a2","refresh_token":"r2","expires_in":3600}"#;
    let dead = r#"{"error":"invalid_grant","error_description":"revoked"}"#;
    let run = |id: &str, saved: Session, replies: Vec<Result<Reply, Lost>>| {
        let dir = Dir::new();
        dir.save(id, &saved);
        let world = Script::new(replies);
        let outcome = fetch_once(id, &world, &dir);
        world.assert_done();
        (outcome, dir.load(id).is_some())
    };
    let (outcome, _) = run(
        "kimi",
        session(),
        vec![reply(401, ""), reply(200, fresh), reply(200, KIMI_USAGE)],
    );
    assert!(matches!(outcome, FetchOutcome::Ok(_)));
    for replies in [
        vec![reply(401, ""), reply(400, dead)],
        vec![reply(401, ""), reply(401, dead)],
        vec![reply(401, ""), reply(401, "{}")],
    ] {
        let (outcome, kept) = run("kimi", session(), replies);
        assert!(matches!(outcome, FetchOutcome::SignedOut) && !kept);
    }
    // 權杖端點剛發了新的權杖，用量端點卻仍回 401；或權杖端點不接受這個用戶端：登入沒有失效
    for replies in [
        vec![reply(401, ""), reply(200, fresh), reply(401, "")],
        vec![reply(401, ""), reply(401, r#"{"error":"invalid_client"}"#)],
        vec![reply(401, ""), reply(403, "")],
    ] {
        let (outcome, kept) = run("kimi", session(), replies);
        let refused = matches!(&outcome, FetchOutcome::Err(text) if text.starts_with(REFUSED));
        assert!(refused && kept);
    }
    let no_refresh = Session {
        refresh: String::new(),
        ..session()
    };
    let (outcome, kept) = run("poe", no_refresh, vec![reply(401, "")]);
    assert!(matches!(outcome, FetchOutcome::SignedOut) && !kept);
}

/// 更新時沒收到回應：一般服務保留權杖下次再試；Kilo 不能重送，要重新登入。
#[test]
fn a_lost_renewal_is_not_replayed_when_the_service_forbids_it() {
    let expiring = Session {
        expires_at: 1,
        ..session()
    };
    for (id, answer, keeps) in [
        ("kimi", lost(), true),
        ("kilo", lost(), false),
        ("kilo", reply(500, ""), false),
        ("kilo", reply(503, ""), true),
        ("kilo", busy(502, 1800), true),
        (
            "kilo",
            reply(429, r#"{"error":"temporarily_unavailable"}"#),
            true,
        ),
        (
            "kilo",
            Err(Lost {
                text: "無法連線".to_string(),
                unsent: true,
            }),
            true,
        ),
    ] {
        let dir = Dir::new();
        dir.save(id, &expiring);
        let world = Script::new([answer]);
        let outcome = fetch_once(id, &world, &dir);
        assert_eq!(dir.load(id).is_some(), keeps, "{id}");
        assert_eq!(matches!(outcome, FetchOutcome::Err(_)), keeps, "{id}");
    }
    // 暫時不處理：照服務要求的時間延後，不會馬上重送
    for (answer, minutes) in [(reply(503, ""), 15), (busy(502, 1800), 30)] {
        let dir = Dir::new();
        dir.save("kilo", &expiring);
        let (backoff, start) = (Backoff::new(), Instant::now());
        let world = Script::new([answer]);
        let _ = fetch_with(connector("kilo"), &world, &dir.0, &backoff, start);
        let at = |minute: u64| start + Duration::from_secs(minute * 60);
        assert!(backoff.holds("kilo", at(minutes - 1)) && !backoff.holds("kilo", at(minutes + 1)));
    }
}

/// 更新途中憑證檔被別的程式鎖住：照常使用新權杖、不作廢也不刪除，解除後補寫；
/// 一開始就讀不到時不連網，也不當成已登出。
#[test]
fn a_locked_credential_keeps_the_renewed_token() {
    let dir = Dir::new();
    dir.save(
        "kilo",
        &Session {
            expires_at: 1,
            ..session()
        },
    );
    let file = dir.0.join("secrets").join("ai-kilo.bin");
    let held = Rc::new(RefCell::new(None));
    let (slot, path) = (Rc::clone(&held), file.clone());
    let world = Script {
        meanwhile: Some((
            0,
            Box::new(move || {
                *slot.borrow_mut() = Some(crate::secret_store::tests::lock(&path));
            }),
        )),
        ..Script::new([
            reply(200, KILO_TOKENS),
            reply(200, r#"{"balance":{"credits":1}}"#),
        ])
    };
    let outcome = fetch_once("kilo", &world, &dir);
    assert!(matches!(outcome, FetchOutcome::Ok(_)));
    world.assert_done();
    assert!(dir.load("kilo").is_some_and(|s| s.refresh == "next-SECRET"));
    held.borrow_mut().take();
    assert!(dir.load("kilo").is_some_and(|s| s.refresh == "next-SECRET"));

    let _lock = crate::secret_store::tests::lock(&file);
    let world = Script::new([]);
    let outcome = fetch_once("kilo", &world, &dir);
    assert!(matches!(outcome, FetchOutcome::Err(_)));
}

/// 403 與 429：保留登入、拉長間隔，等待期間完全不連線。
#[test]
fn refusals_and_rate_limits_back_off() {
    let dir = Dir::new();
    dir.save("opencode", &session());
    let backoff = Backoff::new();
    let start = Instant::now();
    let at = |minutes: u64| start + Duration::from_secs(minutes * 60);
    let run = |status: Option<u32>, minutes: u64| {
        let body = if status == Some(200) {
            OPENCODE_USAGE
        } else {
            ""
        };
        let world = Script::new(status.map(|s| reply(s, body)));
        let outcome = fetch_with(connector("opencode"), &world, &dir.0, &backoff, at(minutes));
        world.assert_done();
        outcome
    };
    assert!(matches!(run(Some(429), 0), FetchOutcome::Err(_)));
    assert!(matches!(run(None, 0), FetchOutcome::Later));
    assert!(matches!(run(Some(403), 15), FetchOutcome::Err(_)));
    assert!(matches!(run(None, 44), FetchOutcome::Later));
    assert!(matches!(run(Some(200), 45), FetchOutcome::Ok(_)));
    // 成功之後重新從 15 分鐘算起
    assert!(matches!(run(Some(403), 46), FetchOutcome::Err(_)));
    assert!(matches!(run(None, 60), FetchOutcome::Later));
    assert!(matches!(run(Some(200), 61), FetchOutcome::Ok(_)));
    assert!(dir.load("opencode").is_some());
    // 最長 6 小時
    for _ in 0..40 {
        backoff.extend("opencode", start, &Fault::Refused);
    }
    assert!(backoff.holds("opencode", at(359)) && !backoff.holds("opencode", at(361)));
    // 服務要求更久就照做，要求更短仍用自己的間隔
    let backoff = Backoff::new();
    backoff.extend("kimi", start, &later("HTTP 400", Some(7200)));
    assert!(backoff.holds("kimi", at(119)) && !backoff.holds("kimi", at(121)));
    backoff.extend("poe", start, &later("HTTP 400", Some(5)));
    assert!(backoff.holds("poe", at(14)));
}

/// 錯誤訊息只有固定文字與狀態碼：回應裡的權杖、信箱或網址都不會出現。
#[test]
fn error_text_never_repeats_the_response() {
    let nasty = r#"{"error":"someone@example.com access-SECRET","message":"refresh-SECRET"}"#;
    for id in CONNECTORS.map(Connector::id) {
        for status in [200, 400, 403, 418, 429, 500] {
            let dir = Dir::new();
            dir.save(id, &session());
            let world = Script::new([reply(status, nasty)]);
            let text = match fetch_once(id, &world, &dir) {
                FetchOutcome::Err(text) => Some(text),
                _ => None,
            };
            let text = text.expect("a temporary failure");
            assert!(
                !text.contains("SECRET") && !text.contains('@'),
                "{id}: {text}"
            );
        }
    }
}

#[test]
fn signing_out_deletes_the_token_first_and_revokes_when_possible() {
    for (id, replies, revoked) in [
        ("kimi", vec![], None),
        ("minimax", vec![], None),
        ("poe", vec![], None),
        (
            "opencode",
            vec![reply(200, "")],
            Some("opencode.ai/console/auth/oauth/revoke"),
        ),
        (
            "mistral",
            vec![reply(200, MISTRAL_CONFIG), lost()],
            Some("auth.mistral.ai/oauth2/revoke"),
        ),
        (
            "huggingface",
            vec![lost()],
            Some("huggingface.co/oauth/revoke"),
        ),
        ("kilo", vec![reply(500, "")], Some("uts.kiloapps.io/revoke")),
    ] {
        let dir = Dir::new();
        dir.save(id, &session());
        let world = Script::new(replies);
        assert_eq!(
            sign_out_with(connector(id), &world, &dir.0, &Backoff::new()),
            Ok(())
        );
        world.assert_done();
        assert!(dir.load(id).is_none(), "{id}");
        assert_eq!(world.paths().last().map(String::as_str), revoked, "{id}");
        assert!(matches!(
            fetch_once(id, &Script::default(), &dir),
            FetchOutcome::SignedOut
        ));
    }
}

/// 每個連結都在對照表裡，主機都是完整名稱。
#[test]
fn every_connector_is_in_the_provider_table() {
    for connector in connectors() {
        let id = connector.id();
        assert!(deskkit_common::ai_providers::ai_provider_index(id).is_some());
        for host in connector.hosts() {
            assert!(
                host.contains('.') && !host.contains(['*', '/', ':']),
                "{host}"
            );
        }
        let world = Script::default();
        let link = Link::new(&world, connector);
        assert!(link.send(&Call::get("example.com", "/", ACCESS)).is_err());
        assert!(world.calls().is_empty());
    }
}

const CODEX_USAGE: &str = r#"{"plan_type":"plus","rate_limit":{
    "primary_window":{"used_percent":12,"limit_window_seconds":18000,"reset_at":1797003600}}}"#;
const CLAUDE_USAGE: &str =
    r#"{"five_hour":{"utilization":12.0,"resets_at":"2026-12-24T00:00:00Z"}}"#;
const ANTIGRAVITY_USAGE: &str = r#"{"groups":[{"displayName":"Gemini Models","buckets":[
    {"window":"5h","remainingFraction":0.75,"resetTime":"2026-12-24T00:00:00Z"}]}]}"#;
const OPENROUTER_USAGE: &str = r#"{"data":{"total_credits":10.0,"total_usage":2.5}}"#;
const FRESH: &str =
    r#"{"access_token":"new-SECRET","refresh_token":"next-SECRET","expires_in":3600}"#;

/// 最早的四個服務，憑證都用舊版寫入的欄位（證明現有的登入照常有效）。
fn save_older(dir: &Dir, expires_at: i64) {
    let save = |id: &str, json: &str| {
        crate::secret_store::save(&dir.0, &format!("ai-{id}"), json).expect("save");
    };
    let tokens = format!(
        r#""access_token":"{ACCESS}","refresh_token":"{REFRESH}","expires_at":{expires_at}"#
    );
    save(
        "codex",
        &format!(r#"{{"client_id":"oaiapp_a","account_id":"acct",{tokens}}}"#),
    );
    save("claude", &format!("{{{tokens}}}"));
    save(
        "gemini",
        &format!(r#"{{{tokens},"project_id":"proj","tier_id":"t"}}"#),
    );
    save("openrouter", &format!(r#"{{"api_key":"{ACCESS}"}}"#));
}

/// 以固定的回應抓取最早的四個服務之一。
fn fetch_older(
    id: &str,
    world: &dyn World,
    dir: &Dir,
    backoff: &Backoff,
    at: Instant,
) -> FetchOutcome {
    match id {
        "codex" => fetch_with(&Codex, world, &dir.0, backoff, at),
        "claude" => fetch_with(&Claude, world, &dir.0, backoff, at),
        "gemini" => fetch_with(&Antigravity, world, &dir.0, backoff, at),
        _ => fetch_with(&OpenRouter, world, &dir.0, backoff, at),
    }
}

const OLDER: [(&str, &str); 4] = [
    ("codex", CODEX_USAGE),
    ("claude", CLAUDE_USAGE),
    ("gemini", ANTIGRAVITY_USAGE),
    ("openrouter", OPENROUTER_USAGE),
];

/// 每一個請求都只說自己是 `DeskKit`：標頭只有下列幾種，標頭與本文都沒有其他程式的名稱、版本或平台。
fn assert_honest(world: &Script) {
    for sent in world.calls() {
        let agents: Vec<&str> = sent
            .wire
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(agents, [concat!("DeskKit/", env!("CARGO_PKG_VERSION"))]);
        for (name, value) in &sent.wire {
            let known = match name.as_str() {
                "Accept" | "User-Agent" | "Authorization" | "Content-Type" => true,
                "anthropic-beta" => value == "oauth-2025-04-20",
                "ChatGPT-Account-Id" => value == "acct",
                _ => false,
            };
            assert!(known, "{}: {name}", sent.path);
        }
        let all = format!("{:?} {}", sent.wire, sent.body).to_ascii_lowercase();
        for claim in [
            "claude-cli",
            "claude code",
            "antigravity",
            "x-client",
            "darwin",
            "arm64",
            "windows",
            "\"idetype\":9",
        ] {
            assert!(!all.contains(claim), "{}: {claim}", sent.path);
        }
    }
}

/// Claude 與 Antigravity 的登入、開通、更新與用量，以及另外兩個服務：全部誠實。
#[test]
fn older_services_only_ever_say_they_are_deskkit() {
    // 登入（含第一次開通）
    let world = Script::new([reply(200, FRESH)]);
    let link = Link::requests(&world, claude::HOSTS);
    let signed_in = claude::exchange(&link, "code", "verifier", "http://localhost:9/callback");
    assert_eq!(signed_in.expect("claude").refresh_token, "next-SECRET");
    assert_eq!(world.paths(), ["console.anthropic.com/v1/oauth/token"]);
    assert_honest(&world);

    let world = Script::new([
        reply(200, FRESH),
        reply(
            200,
            r#"{"allowedTiers":[{"id":"free-tier","isDefault":true}]}"#,
        ),
        reply(200, r#"{"done":false}"#),
        reply(
            200,
            r#"{"done":true,"response":{"cloudaicompanionProject":{"id":"proj-1"}}}"#,
        ),
    ]);
    let link = Link::requests(&world, antigravity::HOSTS);
    let signed_in = antigravity::exchange(
        &link,
        "code",
        "verifier",
        "http://127.0.0.1:9/oauth2callback",
    );
    assert_eq!(signed_in.expect("antigravity").0.project_id, "proj-1");
    world.assert_done();
    assert_eq!(
        world.paths(),
        [
            "oauth2.googleapis.com/token",
            "cloudcode-pa.googleapis.com/v1internal:loadCodeAssist",
            "cloudcode-pa.googleapis.com/v1internal:onboardUser",
            "cloudcode-pa.googleapis.com/v1internal:onboardUser",
        ]
    );
    let body: Value = serde_json::from_str(&world.calls()[1].body).expect("json");
    assert_eq!(
        body["metadata"],
        serde_json::json!({
            "ideType": "IDE_UNSPECIFIED",
            "platform": "PLATFORM_UNSPECIFIED",
            "pluginType": "PLUGIN_UNSPECIFIED",
        })
    );
    assert_honest(&world);

    let world = Script::new([reply(200, r#"{"key":"sk-or-SECRET"}"#)]);
    let link = Link::requests(&world, openrouter::HOSTS);
    assert!(openrouter::exchange(&link, "code", "verifier").is_ok());
    assert_honest(&world);

    // 更新權杖後讀取用量；寫回的格式與舊版相同
    let dir = Dir::new();
    save_older(&dir, NOW + 10);
    for (id, usage) in OLDER {
        let mut replies = vec![reply(200, FRESH), reply(200, usage)];
        if id == "openrouter" {
            let _ = replies.remove(0);
        }
        let world = Script::new(replies);
        let outcome = fetch_older(id, &world, &dir, &Backoff::new(), Instant::now());
        assert!(matches!(outcome, FetchOutcome::Ok(_)), "{id}");
        world.assert_done();
        assert_honest(&world);
    }
    let codex: CodexCredential = load_credential(&dir.0, "ai-codex").expect("codex");
    assert_eq!(
        (codex.refresh_token.as_str(), codex.account_id.as_str()),
        ("next-SECRET", "acct")
    );
    let claude: ClaudeCredential = load_credential(&dir.0, "ai-claude").expect("claude");
    assert_eq!(claude.access_token, "new-SECRET");
    let google: GeminiCredential = load_credential(&dir.0, "ai-gemini").expect("gemini");
    assert_eq!(
        (google.expires_at, google.project_id.as_str()),
        (NOW + 3600, "proj")
    );
    let key: OpenRouterCredential = load_credential(&dir.0, "ai-openrouter").expect("openrouter");
    assert_eq!(key.api_key, ACCESS);
}

/// 服務拒絕 `DeskKit`：說明原因、保留登入、只送一個請求，之後依共用的間隔不再連線。
#[test]
fn a_refusal_is_reported_and_not_retried() {
    let start = Instant::now();
    let minutes = |m: u64| start + Duration::from_secs(m * 60);
    for (id, usage) in OLDER {
        let dir = Dir::new();
        save_older(&dir, NOW + 3600);
        let backoff = Backoff::new();
        let refused = || {
            // OpenRouter 的第二個端點是官方的備援，不是重試
            let times = if id == "openrouter" { 2 } else { 1 };
            Script::new((0..times).map(|_| reply(403, r#"{"error":{"message":"refresh-SECRET"}}"#)))
        };
        let world = refused();
        let outcome = fetch_older(id, &world, &dir, &backoff, start);
        assert!(
            matches!(&outcome, FetchOutcome::Err(text) if text == REFUSED),
            "{id}"
        );
        world.assert_done();
        let idle = Script::default();
        let outcome = fetch_older(id, &idle, &dir, &backoff, minutes(14));
        assert!(matches!(outcome, FetchOutcome::Later), "{id}");
        let world = refused();
        let _ = fetch_older(id, &world, &dir, &backoff, minutes(15));
        world.assert_done();
        let outcome = fetch_older(id, &idle, &dir, &backoff, minutes(44));
        assert!(matches!(outcome, FetchOutcome::Later), "{id}");
        assert!(crate::secret_store::load(&dir.0, &format!("ai-{id}")).is_some());

        // 限流時照服務要求的時間等，而且不再送第二個請求
        let backoff = Backoff::new();
        let world = Script::new([busy(429, 7200)]);
        let outcome = fetch_older(id, &world, &dir, &backoff, start);
        assert!(matches!(outcome, FetchOutcome::Err(_)), "{id}");
        world.assert_done();
        let outcome = fetch_older(id, &idle, &dir, &backoff, minutes(119));
        assert!(matches!(outcome, FetchOutcome::Later), "{id}");
        let world = Script::new([reply(200, usage)]);
        let outcome = fetch_older(id, &world, &dir, &backoff, minutes(121));
        assert!(matches!(outcome, FetchOutcome::Ok(_)), "{id}");
    }
    // 開通被拒絕時不再接著要用量
    let dir = Dir::new();
    let google = GeminiCredential {
        access_token: ACCESS.to_string(),
        refresh_token: REFRESH.to_string(),
        expires_at: NOW + 3600,
        project_id: String::new(),
        tier_id: String::new(),
        plan_name: String::new(),
        onboarded_at: 0,
    };
    save_credential(&dir.0, "ai-gemini", &google).expect("save");
    let world = Script::new([reply(403, "")]);
    let outcome = fetch_older("gemini", &world, &dir, &Backoff::new(), start);
    assert!(matches!(&outcome, FetchOutcome::Err(text) if text == REFUSED));
    world.assert_done();
}

/// 權杖端點：只有更新權杖作廢才是登出；訊息只有狀態碼與認得的代碼。
#[test]
fn only_a_dead_refresh_token_signs_out() {
    let answer = |status: u32, body: &str| {
        reply(status, body)
            .expect("reply")
            .into_token()
            .expect_err("an error")
    };
    for (status, body) in [
        (400, r#"{"error":"invalid_grant"}"#),
        (401, r#"{"error":"invalid_grant","error_description":"x"}"#),
        (401, r#"{"error":{"code":"refresh_token_reused"}}"#),
        (401, ""),
    ] {
        assert_eq!(answer(status, body), Fault::Expired, "{status} {body}");
    }
    for (status, body, text) in [
        (
            401,
            r#"{"error":"invalid_client"}"#,
            "服務拒絕了 DeskKit 的連線（invalid_client）",
        ),
        (403, "<html>refresh-SECRET</html>", REFUSED),
        (400, r#"{"error":"refresh-SECRET"}"#, "HTTP 400"),
        (400, r#"{"error":"some_new_code"}"#, "HTTP 400"),
        (
            400,
            r#"{"error":"invalid_scope","error_description":"a@b.c"}"#,
            "登入伺服器回報 invalid_scope",
        ),
        (502, "refresh-SECRET", "HTTP 502"),
    ] {
        let fault = answer(status, body);
        assert_ne!(fault, Fault::Expired);
        assert_eq!(fault.text(), text);
    }
}

#[test]
fn retry_after_accepts_seconds_and_dates() {
    // 2026-12-24 00:00:00 UTC
    let now = days_from_civil(2026, 12, 24) * 86_400;
    let wait = |raw: &str| retry_wait(raw, now).map(|d| d.as_secs());
    assert_eq!(wait(" 120 "), Some(120));
    assert_eq!(wait("Thu, 24 Dec 2026 00:30:05 GMT"), Some(1805));
    // 太久的壓到一天
    assert_eq!(wait("99999999999"), Some(86_400));
    for bad in [
        "",
        "0",
        "-5",
        "soon",
        "1.5",
        "Wed, 23 Dec 2026 00:00:00 GMT",
        "Thu, 24 Dec 2026 00:30:05 PST",
        "Thu, 99 Dec 2026 00:30:05 GMT",
        "Thu, 24 Foo 2026 00:30:05 GMT",
        "Thu, 24 Dec 9999999999999999999 00:00:00 GMT",
    ] {
        assert_eq!(wait(bad), None, "{bad}");
    }
    assert_eq!(
        wait("Thu, 24 Dec 2026 4294967295:4294967295:4294967295 GMT"),
        Some(86_400)
    );
}

/// 更新權杖、讀取用量或登入進行到一半時登出：不寫回權杖，也不回報剛才的結果。
#[test]
fn signing_out_during_a_request_is_final() {
    let sign_out = |dir: &Dir, id: &str| -> Box<dyn Fn()> {
        let (path, id) = (dir.0.clone(), id.to_string());
        Box::new(move || {
            crate::ai_login::delete_credential(&path, &format!("ai-{id}")).expect("sign out");
        })
    };
    // 第 0 個請求是更新權杖，第 1 個是用量
    for at in [0, 1] {
        for (id, usage) in OLDER {
            if id == "openrouter" && at == 1 {
                continue;
            }
            let dir = Dir::new();
            save_older(&dir, NOW + 10);
            let mut replies = vec![reply(200, FRESH), reply(200, usage)];
            if id == "openrouter" {
                let _ = replies.remove(0);
            } else if at == 0 {
                replies.pop();
            }
            if id == "codex" && at == 0 {
                // 更新途中登出：剛換到的權杖也作廢
                replies.push(reply(
                    200,
                    r#"{"revocation_endpoint":"https://auth.openai.com/oauth/revoke"}"#,
                ));
                replies.push(reply(200, ""));
            }
            let world = Script {
                meanwhile: Some((at, sign_out(&dir, id))),
                ..Script::new(replies)
            };
            let outcome = fetch_older(id, &world, &dir, &Backoff::new(), Instant::now());
            assert!(matches!(outcome, FetchOutcome::SignedOut), "{id} {at}");
            assert!(crate::secret_store::load(&dir.0, &format!("ai-{id}")).is_none());
            world.assert_done();
            if id == "codex" && at == 0 {
                assert!(world.calls()[2].body.contains("token=next-SECRET"));
            }
        }
        let dir = Dir::new();
        dir.save(
            "kimi",
            &Session {
                expires_at: 1,
                ..session()
            },
        );
        let mut replies = vec![reply(200, FRESH), reply(200, KIMI_USAGE)];
        replies.truncate(at + 1);
        let world = Script {
            meanwhile: Some((at, sign_out(&dir, "kimi"))),
            ..Script::new(replies)
        };
        assert!(matches!(
            fetch_once("kimi", &world, &dir),
            FetchOutcome::SignedOut
        ));
        assert!(dir.load("kimi").is_none());
        world.assert_done();
    }

    // 更新途中換成另一次登入：保留新的登入，也不說成已登出
    let dir = Dir::new();
    let expiring = Session {
        expires_at: 1,
        ..session()
    };
    dir.save("kimi", &expiring);
    let path = dir.0.clone();
    let other = Session {
        access: "another account".to_string(),
        ..session()
    };
    let world = Script {
        meanwhile: Some((
            0,
            Box::new(move || save_credential(&path, "ai-kimi", &other).expect("save")),
        )),
        ..Script::new([reply(200, FRESH)])
    };
    assert!(matches!(
        fetch_once("kimi", &world, &dir),
        FetchOutcome::Later
    ));
    assert_eq!(dir.load("kimi").expect("kept").access, "another account");

    // 登入途中登出
    let dir = Dir::new();
    let device = r#"{"device_code":"dev","user_code":"AB","interval":5,"expires_in":600,
        "verification_uri_complete":"https://auth.kimi.com/verify?c=AB"}"#;
    let world = Script {
        meanwhile: Some((1, sign_out(&dir, "kimi"))),
        ..Script::new([reply(200, device), reply(200, FRESH)])
    };
    let result = sign_in_with(connector("kimi"), &world, &dir.0, &Backoff::new());
    assert!(result.is_err() && dir.load("kimi").is_none());
}

/// 剛登入就被用量端點拒絕：保留登入並回報被拒絕，不會變成「沒有登入」。
#[test]
fn a_fresh_sign_in_survives_a_refused_first_read() {
    let dir = Dir::new();
    let saved = OpenRouterCredential {
        api_key: ACCESS.to_string(),
    };
    save_credential(&dir.0, "ai-openrouter", &saved).expect("save");
    let refused = || Script::new([reply(401, ""), reply(401, "")]);
    let backoff = Backoff::default();
    let now = Instant::now();
    let first = fetch_as(&OpenRouter, &refused(), &dir.0, &backoff, now, true);
    assert!(matches!(first, FetchOutcome::Err(text) if text == REFUSED));
    assert!(load_credential::<OpenRouterCredential>(&dir.0, "ai-openrouter").is_some());
    // 之後的更新仍被拒絕：金鑰真的失效，需要重新登入
    let later = now + Duration::from_secs(3_600);
    let next = fetch_as(&OpenRouter, &refused(), &dir.0, &backoff, later, false);
    assert!(matches!(next, FetchOutcome::SignedOut));
}

/// 只同意登入、沒有同意使用方案：說明原因，並作廢剛換到的權杖。
#[test]
fn chatgpt_without_the_plan_scope_is_not_kept() {
    let claims = format!(
        r#"{{"iss":"https://auth.openai.com","aud":"oaiapp_a","nonce":"n","sub":"u","exp":{}}}"#,
        crate::ai_login::now_unix() + 600
    );
    let tokens = |scope: &str| {
        format!(
            r#"{{"access_token":"{ACCESS}","refresh_token":"{REFRESH}","expires_in":3600,"id_token":"{}","scope":"{scope}"}}"#,
            id_token(&claims)
        )
    };
    let discovery = r#"{"issuer":"https://auth.openai.com","revocation_endpoint":"https://auth.openai.com/revoke"}"#;
    let exchange = |world: &Script| {
        let link = Link::requests(world, codex::HOSTS);
        codex::exchange(
            &link,
            "code",
            "verifier",
            "http://127.0.0.1:9/x",
            "oaiapp_a",
            "n",
            None,
        )
    };
    let world = Script::new([
        reply(200, &tokens("openid profile email")),
        reply(200, discovery),
        reply(200, discovery),
        reply(200, ""),
    ]);
    let error = exchange(&world).expect_err("scope");
    assert_eq!(error, crate::ai_login::LOGIN_NO_USAGE_SCOPE);
    assert!(world.paths().last().is_some_and(|p| p.ends_with("/revoke")));
    world.assert_done();
    let world = Script::new([
        reply(200, &tokens("openid chatgpt.tokens.use.direct")),
        reply(200, discovery),
    ]);
    assert!(exchange(&world).is_ok());
    world.assert_done();
}

fn later(text: &str, seconds: Option<u64>) -> Fault {
    Fault::Later {
        text: text.to_string(),
        wait: seconds.map(Duration::from_secs),
    }
}

fn google(project: &str, onboarded_at: i64) -> GeminiCredential {
    GeminiCredential {
        access_token: ACCESS.to_string(),
        refresh_token: REFRESH.to_string(),
        expires_at: NOW + 3600,
        project_id: project.to_string(),
        tier_id: String::new(),
        plan_name: String::new(),
        onboarded_at,
    }
}

/// 被限流：1、5、15 分鐘後各再試一次，之後維持 15 分鐘；`Retry-After` 更久時照做。
#[test]
fn a_rate_limit_is_retried_soon_then_at_the_normal_pace() {
    let dir = Dir::new();
    save_credential(&dir.0, "ai-gemini", &google("proj-1", NOW)).expect("save");
    let (backoff, start) = (Backoff::new(), Instant::now());
    let at = |seconds: u64| start + Duration::from_secs(seconds);
    let idle = Script::default();
    let mut now = 0;
    for (gap, early) in [(60, true), (300, true), (900, false), (900, false)] {
        let world = Script::new([reply(429, "SECRET")]);
        let outcome = fetch_older("gemini", &world, &dir, &backoff, at(now));
        assert!(matches!(outcome, FetchOutcome::Err(text) if text == TOO_MANY));
        // 只有一個請求：已有專案就不再開通
        assert_eq!(
            world.paths(),
            ["daily-cloudcode-pa.googleapis.com/v1internal:retrieveUserQuotaSummary"]
        );
        let outcome = fetch_older("gemini", &idle, &dir, &backoff, at(now + gap - 1));
        assert!(matches!(outcome, FetchOutcome::Later));
        let next = backoff.next_early();
        assert_eq!(next, early.then(|| ("gemini", at(now + gap))));
        // 處理過的提早重試不會重複；間隔不變
        backoff.settle("gemini", at(now + gap));
        assert_eq!(backoff.next_early(), None);
        assert!(backoff.holds("gemini", at(now + gap - 1)));
        now += gap;
    }
    // 恢復之後重新計算
    let world = Script::new([reply(200, ANTIGRAVITY_USAGE)]);
    let outcome = fetch_older("gemini", &world, &dir, &backoff, at(now));
    assert!(matches!(outcome, FetchOutcome::Ok(_)));
    assert!(!backoff.holds("gemini", at(now)));
    for (asked, wait, early) in [(120, 120, true), (5, 60, true), (7200, 7200, false)] {
        let backoff = Backoff::new();
        let world = Script::new([busy(429, asked)]);
        let _ = fetch_older("gemini", &world, &dir, &backoff, start);
        assert!(backoff.holds("gemini", at(wait - 1)) && !backoff.holds("gemini", at(wait)));
        assert_eq!(backoff.next_early().is_some(), early, "{asked}");
    }
    // 拒絕（403）不提早重試
    let backoff = Backoff::new();
    let world = Script::new([reply(403, "")]);
    let _ = fetch_older("gemini", &world, &dir, &backoff, start);
    assert_eq!(backoff.next_early(), None);
    assert!(backoff.holds("gemini", at(899)));
}

/// 登入時開通被限流：不會緊接著又把整套開通重做一次；第一次讀取直接說明原因。
#[test]
fn a_rate_limited_onboarding_is_not_repeated_right_after_sign_in() {
    let exchange = |world: &Script| {
        let link = Link::requests(world, antigravity::HOSTS);
        antigravity::exchange(
            &link,
            "code",
            "verifier",
            "http://127.0.0.1:9/oauth2callback",
        )
        .expect("signed in")
    };
    let no_project = r#"{"allowedTiers":[{"id":"free-tier","isDefault":true}]}"#;
    let world = Script::new([
        reply(200, FRESH),
        reply(200, no_project),
        reply(200, r#"{"done":false}"#),
        busy(429, 90),
    ]);
    let (saved, trouble) = exchange(&world);
    world.assert_done();
    assert_eq!(saved.onboarded_at, 0, "還沒完成：限流結束後再開通");
    let trouble = trouble.expect("limited");
    let dir = Dir::new();
    save_credential(&dir.0, "ai-gemini", &saved).expect("save");
    let (backoff, start) = (Backoff::new(), Instant::now());
    backoff.extend("gemini", start, &trouble);
    let idle = Script::default();
    let first = fetch_as(&Antigravity, &idle, &dir.0, &backoff, start, true);
    assert!(matches!(first, FetchOutcome::Err(text) if text == TOO_MANY));
    // 限流結束：完成開通、記住專案並讀到用量
    let world = Script::new([
        reply(200, r#"{"cloudaicompanionProject":"proj-1"}"#),
        reply(200, ANTIGRAVITY_USAGE),
    ]);
    let after = start + Duration::from_secs(90);
    let outcome = fetch_as(&Antigravity, &world, &dir.0, &backoff, after, false);
    assert!(matches!(outcome, FetchOutcome::Ok(_)));
    let kept: GeminiCredential = load_credential(&dir.0, "ai-gemini").expect("saved");
    assert_eq!(kept.project_id, "proj-1");

    // 服務說開通完成卻沒有給專案：只問一次，之後的更新也不重做開通
    let world = Script::new([
        reply(200, FRESH),
        reply(200, no_project),
        reply(200, r#"{"done":true,"response":{}}"#),
    ]);
    let (saved, trouble) = exchange(&world);
    world.assert_done();
    assert!(trouble.is_none() && saved.project_id.is_empty());
    assert_eq!(saved.onboarded_at, NOW);
    save_credential(&dir.0, "ai-gemini", &saved).expect("save");
    let world = Script::new([reply(200, ANTIGRAVITY_USAGE)]);
    let outcome = fetch_as(&Antigravity, &world, &dir.0, &backoff, after, true);
    assert!(matches!(outcome, FetchOutcome::Ok(_)));
    world.assert_done();
    // 一直沒有完成：次數有上限
    let mut replies = vec![reply(200, FRESH), reply(200, no_project)];
    replies.extend((0..4).map(|_| reply(200, r#"{"done":false}"#)));
    let world = Script::new(replies);
    let _ = exchange(&world);
    world.assert_done();
    assert_eq!(*world.pauses.borrow(), [5, 5, 5]);
}
