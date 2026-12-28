use super::*;

/// 紀錄全程式共用一份：會寫入紀錄的測試輪流執行。
pub(in crate::ai_login) static TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

const SECRETS: [&str; 7] = [
    "sk-ant-oat01-secret",
    "person@example.com",
    "org-1234567890abcdef",
    r"C:\Users\person",
    "ya29.token",
    "acct_998877665544",
    "raw output",
];

/// 帳號、權杖、路徑與程式輸出都不會出現在診斷資料裡，即使服務把它們放進網址或錯誤裡。
#[test]
fn nothing_private_can_appear() {
    let _turn = TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let id = std::process::id();
    let dir = std::env::temp_dir().join(format!("deskkit-diagnostics-{id}-person@example.com"));
    std::fs::create_dir_all(&dir).expect("dir");
    program_started("claude", Some(Install::Npm));
    at("claude", Step::Version);
    version("claude", [2, 1, 358]);
    at("claude", Step::SignIn);
    exit_code("claude", Some(1));
    signed_in("claude", false);
    let took = Duration::from_millis(1234);
    program_done("claude", took, Some(Trouble::SignedOut));
    // 其他測試可能留下別的服務的紀錄：只看這個服務
    let text = report(&dir);
    let text = text.split("\n[").find(|part| part.starts_with("claude]"));
    let text = text.expect("claude");
    assert!(!text.contains("讀取方式") && !text.contains("畫面停在"));
    // 改讀用量畫面：只寫方式、階段與有沒有看到百分比
    at("claude", Step::Usage);
    assert!(report(&dir).contains("讀取方式：指令輸出\n"));
    stage("claude", Stage::Panel);
    let screen = |saw| format!("讀取方式：用量畫面\n畫面停在：用量畫面\n看到百分比：{saw}\n");
    assert!(report(&dir).contains(&screen("否")));
    saw_percentages("claude");
    stage("claude", Stage::Panel);
    assert!(report(&dir).contains(&screen("是")));
    at("claude", Step::SignIn);
    exit_code("claude", Some(1));
    {
        let _mine = working_on("mistral");
        for secret in SECRETS {
            let path = format!("/v1/{secret}/usage?key={secret}#{secret}");
            request(
                "api.example.com",
                &path,
                Some((429, Some(Duration::from_secs(90)))),
            );
            let text = report(&dir);
            for secret in SECRETS {
                assert!(!text.contains(secret), "{text}");
            }
        }
        request("api.example.com", "/api/oauth/usage", Some((429, None)));
    }
    // 不屬於任何服務的請求不記
    request("other.example.com", "/v1", None);
    browser_result("mistral", false);
    assert!(!keeps_failing("mistral"));
    browser_result("mistral", false);
    assert!(keeps_failing("mistral"));
    let text = report(&dir);
    for expected in [
        "[claude]",
        "上次使用：npm",
        "版本：2.1.358",
        "已登入：否",
        "結束代碼：1",
        "停在「確認登入」（SignedOut），1.2 秒",
        "最近的連線：HTTP 429 api.example.com/api/oauth/usage",
        "連續讀不到用量：2 次",
    ] {
        assert!(text.contains(expected), "{expected}\n{text}");
    }
    assert!(!text.contains("other.example.com"));
    browser_result("mistral", true);
    assert!(!keeps_failing("mistral"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn identifiers_in_paths_are_hidden() {
    let fixed = "/v1internal:retrieveUserQuotaSummary";
    for (path, clean) in [
        ("/api/oauth/usage", "/api/oauth/usage"),
        (fixed, fixed),
        ("/v1234567890/x", "/v1234567890/x"),
        (
            "/v1/organizations/12345678/usage",
            "/v1/organizations/…/usage",
        ),
        ("/u/a%40b.c?x=1", "/u/…"),
    ] {
        assert_eq!(clean_path(path), clean);
    }
}
