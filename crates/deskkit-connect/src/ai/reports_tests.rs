use serde_json::json;

use super::super::super::MAX_QUOTAS;
use super::*;

/// `agy usage --json`（1.6.4）的實際格式；帳號與對話的內容已換掉。
const AGY: &str = include_str!("fixtures/agy_usage.json");
/// Agent SDK 參考文件的 `SDKUsageReport`，附在 `assistant` 訊息上。
const CLAUDE: &str = include_str!("fixtures/claude_usage.jsonl");

fn quota(group: &str, seconds: u64, used: u8, reset: Option<u64>) -> Quota {
    Quota {
        group: group.to_string(),
        window: Window::Seconds(seconds),
        used,
        reset,
    }
}

fn usage(quotas: Vec<Quota>) -> Report {
    Report::Usage(UsageSnapshot::new(None, quotas).expect("quotas"))
}

/// `agy` 回報的是剩餘；沒有寫剩餘量的那一項是不知道，不是用完。
#[test]
fn agy_reports_what_is_left_and_missing_is_unknown() {
    assert_eq!(
        agy(AGY),
        usage(vec![
            quota("Gemini", ONE_WEEK, 1, Some(1_798_798_306)),
            quota("Gemini", FIVE_HOURS, 75, Some(1_798_211_506)),
            quota("Claude/GPT", ONE_WEEK, 0, None),
        ])
    );
    let with = |bucket: &str| {
        agy(&format!(
            r#"{{"command":{{"name":"usage","data":{{"groups":[{{"name":"Gemini Models","buckets":[{bucket}]}}]}}}}}}"#
        ))
    };
    for bucket in [
        r#"{"window":"5h","remaining_fraction":1.5}"#,
        r#"{"window":"5h","remaining_fraction":-0.1}"#,
        r#"{"window":"5h","remaining_fraction":"0.5"}"#,
        r#"{"window":"5h","remaining_amount":0}"#,
        r#"{"window":"5h","remaining_fraction":0.5,"disabled":true}"#,
        r#"{"window":"yearly","remaining_fraction":0.5}"#,
        r#"{"remaining_fraction":0.5}"#,
        "",
    ] {
        assert_eq!(with(bucket), Report::Nothing, "{bucket}");
    }
    for reset in ["soon", "1970-01-01T00:00:00Z"] {
        let odd = format!(r#"{{"window":"5h","remaining_fraction":0,"reset_time":"{reset}"}}"#);
        let expected = usage(vec![quota("Gemini", FIVE_HOURS, 100, None)]);
        assert_eq!(with(&odd), expected, "{reset}");
    }
    for text in [
        "",
        "not json",
        "[]",
        r#"{"command":{"name":"models","data":{"groups":[]}}}"#,
        r#"{"command":{"name":"usage","data":{}}}"#,
        r#"{"status":"ERROR","command":{"name":"usage","data":{"groups":[]}}}"#,
        r#"{"status":"SUCCESS","groups":[]}"#,
    ] {
        assert_eq!(agy(text), Report::Unreadable, "{text}");
    }
    // 群組再多也只留前幾項
    let group = |i| json!({"name": format!("G{i}"), "buckets": [{"window": "5h", "remaining_fraction": 1}]});
    let many = json!({"groups": (0..20).map(group).collect::<Vec<_>>()});
    let count = match agy(&many.to_string()) {
        Report::Usage(snapshot) => snapshot.quotas.len(),
        _ => 0,
    };
    assert_eq!(count, MAX_QUOTAS);
}

/// 額度直接放在最外層、`response` 或 `summary`，欄位是駝峰式。
#[test]
fn agy_direct_and_camel_case_payloads_are_read() {
    let groups = json!([{"displayName": "Gemini Models", "buckets": [
        {"bucketId": "gemini-weekly", "remainingFraction": 0.6, "resetTime": "2027-01-01T10:11:46.123Z"},
        {"bucketId": "gemini-5h", "window": "5h", "remaining": {"remainingFraction": 0.9}},
    ]}, {"displayName": "Claude and GPT models", "buckets": [
        {"bucketId": "3p-5h", "remaining": {"case": "remainingFraction", "value": 1}},
        {"bucketId": "3p-weekly", "remaining": {"case": "remainingAmount", "value": 3}},
    ]}]);
    let expected = || {
        usage(vec![
            quota("Gemini", ONE_WEEK, 40, Some(1_798_798_306)),
            quota("Gemini", FIVE_HOURS, 10, None),
            quota("Claude/GPT", FIVE_HOURS, 0, None),
        ])
    };
    for payload in [
        json!({ "groups": groups }),
        json!({"response": { "groups": groups }}),
        json!({"summary": { "groups": groups }}),
    ] {
        assert_eq!(agy(&payload.to_string()), expected(), "{payload}");
    }
}

/// Claude Code 回報的是已用；單一模型的額度不是整體額度。
#[test]
fn claude_code_usage_comes_from_the_structured_report() {
    assert_eq!(
        claude_code(CLAUDE),
        usage(vec![
            quota("", FIVE_HOURS, 37, Some(1_798_210_800)),
            quota("", ONE_WEEK, 8, None),
        ])
    );
    let answer = |assistant: &str| {
        claude_code(&format!(
            "{{\"type\":\"assistant\",{assistant}}}\n{{\"type\":\"result\"}}\n"
        ))
    };
    // 沒有額度，也沒有文字報告
    for text in [
        r#""message":{"content":[]}"#,
        r#""usage_report":{"rate_limits":null}"#,
        r#""usage_report":{"rate_limits":{"limits":null}}"#,
        r#""usage_report":{"rate_limits":{"limits":[]}}"#,
    ] {
        assert_eq!(answer(text), Report::Nothing, "{text}");
    }
    assert_eq!(
        answer(r#""error":"authentication_failed","message":{}"#),
        Report::SignedOut
    );
    for text in ["", "Not json\n", "{\"type\":\"system\"}\n"] {
        assert_eq!(claude_code(text), Report::Unreadable, "{text}");
    }
}

/// 沒有結構化的額度時讀文字報告：兩種寫法、剩餘與已用、單一模型與「用法分析」都分得清楚。
#[test]
fn claude_code_text_report_is_the_fallback() {
    let reply = |text: &str| {
        let message =
            json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}});
        let result = json!({"type": "result", "result": text});
        claude_code(&format!("{message}\n{result}\n"))
    };
    let both = || {
        usage(vec![
            quota("", FIVE_HOURS, 12, None),
            quota("", ONE_WEEK, 40, None),
        ])
    };
    let one_line = "Current session: 12% used · resets 3pm (Asia/Taipei)\n\
                    Current week (Opus): 90% used\n\
                    Current week (all models): 60% left · resets Dec 28 at 9am\n\n\
                    What's contributing to your limits usage?\n\
                    Current session 77% used came from subagents\n";
    assert_eq!(reply(one_line), both());
    let blocks = "  Current session\n  ███▌      12.4% used\n  Resets 3pm\n\n\
                  Current week (all models)\n  ████      40% used\n\n\
                  Current week (Sonnet only)\n  █         3% used\n";
    assert_eq!(reply(blocks), both());
    // 分析段落不是額度；沒有寫已用還是剩餘的百分比也不採用
    for text in [
        "What\u{2019}s contributing to your limits usage?\nCurrent session: 77% used\n",
        "Current session: 77%\n",
        "Current session: 177% used\n",
        "Session cost: 12% used\n",
        "Current week (Opus): 90% used\n",
    ] {
        assert_eq!(reply(text), Report::Nothing, "{text}");
    }
    let plan = "You are currently using your subscription to power your Claude Code usage\n";
    assert_eq!(reply(plan), Report::Hidden);
    let failed = |code: &str| reply(&format!("Failed to load usage data: {code}\n"));
    assert_eq!(failed("authentication_error"), Report::SignedOut);
    assert_eq!(failed("rate_limit_error"), Report::Busy);
    assert_eq!(failed("overloaded"), Report::Nothing);
}

/// Codex 的額度是已用百分比；沒有重置時間或時段長度也照樣顯示。
#[test]
fn codex_limits_are_read_in_both_spellings() {
    let reply = json!({"rateLimits": {
        "limitId": "codex", "planType": "plus",
        "primary": {"usedPercent": 18, "windowDurationMins": 300, "resetsAt": 1_798_211_506},
        "secondary": {"usedPercent": 42, "windowDurationMins": 10080, "resetsAt": null},
        "credits": {"balance": "SECRET"},
    }, "rateLimitsByLimitId": {}, "accountId": "SECRET"});
    let expected = UsageSnapshot::new(
        Some("ChatGPT Plus".to_string()),
        vec![
            quota("", FIVE_HOURS, 18, Some(1_798_211_506)),
            quota("", ONE_WEEK, 42, None),
        ],
    );
    assert_eq!(codex(&reply), Report::Usage(expected.expect("usage")));
    let old =
        json!({"rate_limits": {"primary": {"used_percent": 5.4, "window_duration_mins": 300}}});
    assert_eq!(codex(&old), usage(vec![quota("", FIVE_HOURS, 5, None)]));
    for (reply, expected) in [
        (json!({"rateLimits": {"primary": null}}), Report::Nothing),
        (
            json!({"rateLimits": {"primary": {"windowDurationMins": 5}}}),
            Report::Nothing,
        ),
        (json!({"rateLimits": null}), Report::Unreadable),
        (json!({}), Report::Unreadable),
    ] {
        assert_eq!(codex(&reply), expected, "{reply}");
    }
}
