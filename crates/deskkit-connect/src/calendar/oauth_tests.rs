//! `oauth.rs` 的單元測試（不連線到任何授權伺服器）。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use super::*;

fn config(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn google_client() -> ClientConfig {
    ClientConfig {
        client_id: "123-abc.apps.googleusercontent.com".to_string(),
        client_secret: Some("GOCSPX-s3cr3t".to_string()),
    }
}

fn ms_client() -> ClientConfig {
    ClientConfig {
        client_id: "11111111-2222-3333-4444-555555555555".to_string(),
        client_secret: None,
    }
}

#[test]
fn saved_clients_win_over_built_in_ones_and_neither_means_unavailable() {
    let none = BuiltInClients::default();
    let client_config = |provider, config: &_| client_from(provider, config, none);
    let empty = config(&[]);
    assert_eq!(
        client_config(Provider::Google, &empty).err().as_deref(),
        Some("這個版本沒有提供 Google 登入")
    );
    assert_eq!(
        client_config(Provider::Microsoft, &empty).err().as_deref(),
        Some("這個版本沒有提供 Microsoft 登入")
    );
    let id_only = config(&[("google_client_id", " 123-abc.apps.googleusercontent.com ")]);
    assert!(client_config(Provider::Google, &id_only).is_err());
    let built_in = BuiltInClients {
        google_id: Some("built-in-id"),
        google_secret: Some("built-in-secret"),
        microsoft_id: Some("built-in-ms"),
    };
    // 沒有存過的值，或只存了一半：用內建的整組，不混用
    for config in [&empty, &id_only] {
        let google = client_from(Provider::GoogleTasks, config, built_in).ok();
        assert!(
            google
                == Some(ClientConfig {
                    client_id: "built-in-id".to_string(),
                    client_secret: Some("built-in-secret".to_string()),
                })
        );
    }
    let microsoft = client_from(Provider::Microsoft, &empty, built_in).ok();
    assert!(microsoft.is_some_and(|c| c.client_id == "built-in-ms"));
    // 建置環境裡的空字串等於沒有提供
    let blank = BuiltInClients {
        microsoft_id: Some(" "),
        ..none
    };
    assert!(client_from(Provider::Microsoft, &empty, blank).is_err());
    let full = config(&[
        ("google_client_id", " 123-abc.apps.googleusercontent.com "),
        ("google_client_secret", "GOCSPX-s3cr3t"),
        ("ms_client_id", "11111111-2222-3333-4444-555555555555"),
    ]);
    assert!(client_config(Provider::Google, &full).ok() == Some(google_client()));
    assert!(client_config(Provider::Microsoft, &full).ok() == Some(ms_client()));
    assert!(client_from(Provider::Google, &full, built_in).ok() == Some(google_client()));
    assert!(client_from(Provider::Microsoft, &full, built_in).ok() == Some(ms_client()));
    // 含空白、控制字元或引號的值視為未填
    let bad = config(&[("ms_client_id", "abc def"), ("google_client_id", "a\"b")]);
    assert!(client_config(Provider::Microsoft, &bad).is_err());
    assert!(client_config(Provider::Google, &bad).is_err());
}

#[test]
fn provider_arguments_and_redirects() {
    assert_eq!(Provider::from_arg("google"), Some(Provider::Google));
    assert_eq!(Provider::from_arg(" microsoft "), Some(Provider::Microsoft));
    assert_eq!(Provider::from_arg("yahoo"), None);
    assert_eq!(
        Provider::Google.redirect_uri(51_234),
        "http://127.0.0.1:51234"
    );
    assert_eq!(
        Provider::Microsoft.redirect_uri(51_234),
        "http://localhost:51234"
    );
}

#[test]
fn builds_google_auth_url_with_pkce() {
    let url = build_auth_url(
        Provider::Google,
        "123-abc.apps.googleusercontent.com",
        "http://127.0.0.1:51234",
        "st4te",
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
    );
    assert_eq!(
        url,
        "https://accounts.google.com/o/oauth2/v2/auth?client_id=123-abc.apps.googleusercontent.com\
         &response_type=code&redirect_uri=http%3A%2F%2F127.0.0.1%3A51234\
         &scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fcalendar.readonly&state=st4te\
         &code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&code_challenge_method=S256\
         &access_type=offline&prompt=consent"
    );
}

#[test]
fn builds_microsoft_auth_url_with_pkce() {
    let url = build_auth_url(
        Provider::Microsoft,
        "11111111-2222-3333-4444-555555555555",
        "http://localhost:51234",
        "st4te",
        "chal",
    );
    assert_eq!(
        url,
        "https://login.microsoftonline.com/common/oauth2/v2.0/authorize\
         ?client_id=11111111-2222-3333-4444-555555555555&response_type=code\
         &redirect_uri=http%3A%2F%2Flocalhost%3A51234&scope=Calendars.Read%20offline_access\
         &state=st4te&code_challenge=chal&code_challenge_method=S256\
         &response_mode=query&prompt=select_account"
    );
}

#[test]
fn builds_token_forms() {
    assert_eq!(
        build_code_form(&google_client(), "4/0Ab+c", "ver", "http://127.0.0.1:1"),
        "grant_type=authorization_code&client_id=123-abc.apps.googleusercontent.com\
         &code=4%2F0Ab%2Bc&code_verifier=ver&redirect_uri=http%3A%2F%2F127.0.0.1%3A1\
         &client_secret=GOCSPX-s3cr3t"
    );
    // Microsoft 為 public client：不送 client_secret
    let ms = build_code_form(&ms_client(), "M.C1", "ver", "http://localhost:2");
    assert!(!ms.contains("client_secret"));
    assert!(ms.contains("code_verifier=ver"));
    assert_eq!(
        build_refresh_form(Provider::Google, &google_client(), "1//rt"),
        "grant_type=refresh_token&client_id=123-abc.apps.googleusercontent.com\
         &refresh_token=1%2F%2Frt&client_secret=GOCSPX-s3cr3t"
    );
    assert_eq!(
        build_refresh_form(Provider::Microsoft, &ms_client(), "rt"),
        "grant_type=refresh_token&client_id=11111111-2222-3333-4444-555555555555\
         &refresh_token=rt&scope=Calendars.Read%20offline_access"
    );
}

#[test]
fn parses_token_responses() {
    let ok = parse_token_response(
        200,
        r#"{"access_token":"ya29.a0","expires_in":3599,"refresh_token":"1//rt","scope":"x","token_type":"Bearer"}"#,
    );
    let tokens = ok.ok().unwrap();
    assert_eq!(tokens.access_token, "ya29.a0");
    assert_eq!(tokens.refresh_token.as_deref(), Some("1//rt"));
    assert_eq!(tokens.expires_in, 3_599);

    let refreshed = parse_token_response(200, r#"{"access_token":"at2"}"#)
        .ok()
        .unwrap();
    assert_eq!(refreshed.refresh_token, None);
    assert_eq!(refreshed.expires_in, 3_600);

    let rejected = |status, body| parse_token_response(status, body).err();
    assert_eq!(
        rejected(
            400,
            r#"{"error":"invalid_grant","error_description":"Token has been revoked."}"#
        ),
        Some(AuthError::NeedsReconnect)
    );
    assert_eq!(
        rejected(401, r#"{"error":"invalid_client"}"#),
        Some(AuthError::NeedsReconnect)
    );
    assert_eq!(
        rejected(503, r#"{"error":"temporarily_unavailable"}"#),
        Some(AuthError::Unavailable)
    );
    assert_eq!(rejected(200, "<html>"), Some(AuthError::Unavailable));
    assert_eq!(
        rejected(200, r#"{"access_token":""}"#),
        Some(AuthError::Unavailable)
    );
    assert_eq!(
        rejected(200, r#"{"access_token":"a\r\nX-Injected: 1"}"#),
        Some(AuthError::Unavailable)
    );
}

#[test]
fn parses_callback_requests() {
    let code = |request: &str| match parse_callback(request, "st4te") {
        Callback::Code(code) => Some(code),
        _ => None,
    };
    assert_eq!(
        code("GET /?state=st4te&code=4%2F0Ab-c_d&scope=x HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .as_deref(),
        Some("4/0Ab-c_d")
    );
    assert_eq!(
        code("GET /?code=M.C1_BAY&state=st4te HTTP/1.1\r\n\r\n").as_deref(),
        Some("M.C1_BAY")
    );
    // state 不符、缺少 state、其他路徑或方法一律忽略
    for request in [
        "GET /?code=abc&state=other HTTP/1.1\r\n\r\n",
        "GET /?code=abc&state=st4te2 HTTP/1.1\r\n\r\n",
        "GET /?code=abc HTTP/1.1\r\n\r\n",
        "GET /favicon.ico HTTP/1.1\r\n\r\n",
        "GET /callback?code=abc&state=st4te HTTP/1.1\r\n\r\n",
        "POST /?code=abc&state=st4te HTTP/1.1\r\n\r\n",
        "GET /?state=st4te&code= HTTP/1.1\r\n\r\n",
        "",
        "\r\n\r\n",
    ] {
        assert!(
            parse_callback(request, "st4te") == Callback::Ignore,
            "{request}"
        );
    }
    assert!(
        parse_callback(
            "GET /?error=access_denied%3Cscript%3E&state=st4te HTTP/1.1\r\n\r\n",
            "st4te"
        ) == Callback::Denied("access_deniedscript".to_string())
    );
    // 沒有正確 state 的錯誤回報不能中止流程
    assert!(
        parse_callback("GET /?error=access_denied HTTP/1.1\r\n\r\n", "st4te") == Callback::Ignore
    );
}

#[test]
fn percent_decoding_handles_edge_cases() {
    assert_eq!(percent_decode("a%2Fb+c%E5%8F%B0"), "a/b c台");
    assert_eq!(percent_decode("100%"), "100%");
    assert_eq!(percent_decode("%zz%4"), "%zz%4");
    assert_eq!(percent_decode("%E5台"), "\u{fffd}台");
}

fn send_request(port: u16, request_line: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(stream, "{request_line}\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    reply
}

#[test]
fn loopback_listener_accepts_only_matching_state() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = std::thread::spawn(move || {
        let forged = send_request(port, "GET /?code=evil&state=guess HTTP/1.1");
        let icon = send_request(port, "GET /favicon.ico HTTP/1.1");
        let real = send_request(port, "GET /?code=real%2Fcode&state=expected HTTP/1.1");
        (forged, icon, real)
    });
    let code = wait_for_callback(
        &[listener],
        "expected",
        Instant::now() + Duration::from_secs(20),
        &AtomicBool::new(false),
    );
    assert_eq!(code.as_deref(), Ok("real/code"));
    let (forged, icon, real) = client.join().unwrap();
    assert!(forged.starts_with("HTTP/1.1 404"));
    assert!(icon.starts_with("HTTP/1.1 404"));
    assert!(real.starts_with("HTTP/1.1 200"));
    assert!(real.contains("授權完成"));
    // 回應頁不回顯授權碼
    assert!(!real.contains("real"));
}

#[test]
fn loopback_listener_reports_denial_and_timeout() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = std::thread::spawn(move || {
        send_request(port, "GET /?error=access_denied&state=expected HTTP/1.1")
    });
    let denied = wait_for_callback(
        &[listener],
        "expected",
        Instant::now() + Duration::from_secs(20),
        &AtomicBool::new(false),
    );
    assert_eq!(denied.err().as_deref(), Some("授權被拒絕或已取消"));
    assert!(client.join().unwrap().starts_with("HTTP/1.1 200"));

    let idle = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let timed_out = wait_for_callback(
        &[idle],
        "expected",
        Instant::now() + Duration::from_millis(150),
        &AtomicBool::new(false),
    );
    assert_eq!(timed_out.err().as_deref(), Some("等待授權逾時，請重新連結"));
}

#[test]
fn waiting_for_the_browser_can_be_cancelled() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let started = Instant::now();
    let result = wait_for_callback(
        &[listener],
        "expected",
        started + Duration::from_secs(20),
        &cancel,
    );
    canceller.join().unwrap();
    assert_eq!(result.err().as_deref(), Some(FLOW_CANCELLED));
    assert!(started.elapsed() < Duration::from_secs(5));
}

const OWNER: &str = "com.deskkit.calendar";

#[test]
fn connection_state_follows_secret_store() {
    let dir = std::env::temp_dir().join(format!("deskkit-oauth-test-{}", std::process::id()));
    let name = Provider::Microsoft.secret_name(OWNER).unwrap();
    assert!(!is_connected(OWNER, Provider::Microsoft, &dir));
    assert_eq!(
        access_token(OWNER, Provider::Microsoft, &ms_client(), &dir).err(),
        Some(AuthError::NotConnected)
    );
    secret_store::save(&dir, &name, "rt").unwrap();
    assert!(is_connected(OWNER, Provider::Microsoft, &dir));
    // Microsoft 中斷連結不需連線：只刪除本機權杖
    disconnect(OWNER, Provider::Microsoft, &dir).unwrap();
    assert!(!is_connected(OWNER, Provider::Microsoft, &dir));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 換發進行到一半時中斷連結、移除小工具或重新登入：換回來的權杖不寫回、不快取、不使用。
#[test]
fn a_refresh_never_brings_back_a_disconnected_account() {
    let answer = r#"{"access_token":"at-late","refresh_token":"rt-late","expires_in":3600}"#;
    for (idx, provider) in [Provider::Microsoft, Provider::MicrosoftTodo]
        .into_iter()
        .enumerate()
    {
        let dir =
            std::env::temp_dir().join(format!("deskkit-oauth-race-{}-{idx}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let widget = format!("com.example.race{idx}");
        let name = provider.secret_name(&widget).unwrap();
        let load = || secret_store::load(&dir, &name);
        // `meanwhile` 在伺服器回應送達之前執行
        let refresh = |meanwhile: &dyn Fn()| {
            secret_store::save(&dir, &name, "rt").unwrap();
            access_token_with(&widget, provider, &ms_client(), &dir, &|_, _, form| {
                assert!(form.contains("refresh_token=rt"));
                meanwhile();
                Ok((200, answer.to_string()))
            })
        };
        let gone = Err(AuthError::NotConnected);
        assert_eq!(
            refresh(&|| disconnect(&widget, provider, &dir).unwrap()),
            gone
        );
        assert_eq!(load(), None);
        assert_eq!(refresh(&|| forget_widget_tokens(&widget, &dir)), gone);
        assert_eq!(load(), None);
        // 換成另一次登入：保留新的登入
        let sign_in = || secret_store::save(&dir, &name, "rt-other").unwrap();
        assert_eq!(refresh(&sign_in), gone);
        assert_eq!(load().as_deref(), Some("rt-other"));
        assert!(cached_token(&widget, provider, &ms_client()).is_none());
        // 沒有人插隊：照常輪替並快取
        assert_eq!(refresh(&|| {}), Ok("at-late".to_string()));
        assert_eq!(load().as_deref(), Some("rt-late"));
        assert!(cached_token(&widget, provider, &ms_client()).is_some());
        // 換發途中憑證檔被別的程式鎖住：輪替後的權杖不能遺失，解除後補寫
        clear_cached_token(&widget, provider);
        let file = dir.join("secrets").join(format!("{name}.bin"));
        let held = std::cell::RefCell::new(None);
        let lock = || *held.borrow_mut() = Some(secret_store::tests::lock(&file));
        assert_eq!(refresh(&lock), Ok("at-late".to_string()));
        assert_eq!(load().as_deref(), Some("rt-late"));
        held.borrow_mut().take();
        assert_eq!(load().as_deref(), Some("rt-late"));
        // 一開始就讀不到：暫時無法更新，不是未連結
        clear_cached_token(&widget, provider);
        lock();
        let offline = access_token_with(&widget, provider, &ms_client(), &dir, &|_, _, _| {
            unreachable!("沒有權杖時不連網")
        });
        assert_eq!(offline.err(), Some(AuthError::Unavailable));
        held.borrow_mut().take();

        // 登入途中中斷連結：登入取得的權杖也不保存
        let tokens = parse_token_response(200, answer).unwrap();
        let claim = Claim::begin(&dir, &name).unwrap();
        disconnect(&widget, provider, &dir).unwrap();
        assert!(keep_tokens(claim, &widget, provider, &ms_client(), &tokens).is_err());
        assert_eq!(load(), None);
        assert!(cached_token(&widget, provider, &ms_client()).is_none());
        let claim = Claim::begin(&dir, &name).unwrap();
        assert_eq!(
            keep_tokens(claim, &widget, provider, &ms_client(), &tokens),
            Ok(())
        );
        assert_eq!(load().as_deref(), Some("rt-late"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn forgetting_a_widget_removes_only_its_tokens() {
    let dir = std::env::temp_dir().join(format!("deskkit-oauth-forget-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let removed = "com.example.removed";
    for provider in [Provider::Google, Provider::Microsoft] {
        secret_store::save(&dir, &provider.secret_name(removed).unwrap(), "rt").unwrap();
        secret_store::save(&dir, &provider.secret_name(OWNER).unwrap(), "rt").unwrap();
    }
    forget_widget_tokens(removed, &dir);
    for provider in [Provider::Google, Provider::Microsoft] {
        assert!(!is_connected(removed, provider, &dir));
        assert!(is_connected(OWNER, provider, &dir));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn secret_names_are_isolated_per_widget_and_injective() {
    let a = Provider::Google.secret_name("com.example.a_b").unwrap();
    let b = Provider::Google.secret_name("com.example.a.b").unwrap();
    assert_ne!(a, b);
    assert_ne!(
        Provider::Google.secret_name(OWNER),
        Provider::Microsoft.secret_name(OWNER)
    );
    assert_eq!(
        Provider::Google.secret_name(OWNER).as_deref(),
        Some("calendar-google--com_ddeskkit_dcalendar")
    );
    assert!(Provider::Google.secret_name("").is_none());
    assert!(Provider::Google.secret_name("../evil").is_none());
}

#[test]
fn other_widgets_cannot_use_tokens_connected_by_calendar() {
    let dir = std::env::temp_dir().join(format!("deskkit-oauth-isolation-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let owner_name = Provider::Microsoft.secret_name(OWNER).unwrap();
    secret_store::save(&dir, &owner_name, "owner-refresh-token").unwrap();
    // 另一個小工具（即使宣告了行事曆權限）看不到、也用不到官方行事曆連結的帳號
    let intruder = "com.example.intruder";
    assert!(is_connected(OWNER, Provider::Microsoft, &dir));
    assert!(!is_connected(intruder, Provider::Microsoft, &dir));
    assert_eq!(
        access_token(intruder, Provider::Microsoft, &ms_client(), &dir).err(),
        Some(AuthError::NotConnected)
    );
    // 它的中斷連結也不會刪掉別人的權杖
    disconnect(intruder, Provider::Microsoft, &dir).unwrap();
    assert!(is_connected(OWNER, Provider::Microsoft, &dir));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn legacy_shared_token_is_adopted_only_by_official_calendar() {
    let dir = std::env::temp_dir().join(format!("deskkit-oauth-legacy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let legacy = Provider::Microsoft.legacy_secret_name();
    secret_store::save(&dir, legacy, "legacy-rt").unwrap();
    // 其他小工具不會接手舊版共用權杖
    adopt_legacy_token("com.example.intruder", Provider::Microsoft, &dir);
    assert!(!is_connected(
        "com.example.intruder",
        Provider::Microsoft,
        &dir
    ));
    assert!(secret_store::load(&dir, legacy).is_some());
    // 官方行事曆接手後，舊檔刪除
    adopt_legacy_token(OWNER, Provider::Microsoft, &dir);
    assert!(is_connected(OWNER, Provider::Microsoft, &dir));
    assert!(secret_store::load(&dir, legacy).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}
