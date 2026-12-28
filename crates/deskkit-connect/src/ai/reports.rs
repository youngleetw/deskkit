//! 官方程式輸出的用量：只取額度的時段、比例與重置時間，其他內容（可能有帳號資料）全部忽略。
//!
//! 欄位名稱與陷阱（Claude Code 文字報告的「What's contributing…」段落不是額度、`agy` 的駝峰式欄位）
//! 參考 `CodexBar`（MIT，見 `docs/THIRD_PARTY_ASSETS.md`）的文件；程式碼為自行撰寫。
#![forbid(unsafe_code)]

use serde_json::Value;

use super::reset_time::{self, Clock};

use super::super::{
    FIVE_HOURS, ONE_MONTH, ONE_WEEK, Quota, UsageSnapshot, Window, antigravity_group,
    chatgpt_plan_name, parse_claude_usage, parse_iso8601_unix, percent,
};

/// 程式輸出的內容。
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Report {
    Usage(UsageSnapshot),
    SignedOut,
    /// 看得懂，但沒有任何可用的額度
    Nothing,
    /// 方案有用量，但官方程式不提供數字（部分組織與教育方案）
    Hidden,
    /// 官方程式被服務限流
    Busy,
    Unreadable,
}

impl Report {
    pub(super) fn from_quotas(snapshot: Option<UsageSnapshot>) -> Self {
        snapshot.map_or(Self::Nothing, Self::Usage)
    }
}

/// 第一個存在的欄位。
fn field<'a>(value: &'a Value, names: &[&str]) -> Option<&'a Value> {
    names.iter().find_map(|name| value.get(name))
}

/// `agy usage --json`：`command.data.groups`，或直接就是額度內容（`groups` 在最外層、`response` 或
/// `summary`）。同一份 JSON 的 `usage` 是權杖數，與額度無關。剩餘比例缺少或不合理就是不知道，
/// 略過那一項，不當成 0。
pub(super) fn agy(text: &str) -> Report {
    let parsed = serde_json::from_str::<Value>(text).unwrap_or_default();
    let wrapped = parsed.get("command").is_some() || parsed.get("status").is_some();
    let data = if wrapped {
        let fine = field(&parsed, &["status"]).is_none_or(|s| s.as_str() == Some("SUCCESS"));
        let named = parsed.pointer("/command/name").and_then(Value::as_str) == Some("usage");
        parsed.pointer("/command/data").filter(|_| fine && named)
    } else {
        let inner = field(&parsed, &["response", "summary"]);
        inner.filter(|v| v.is_object()).or(Some(&parsed))
    };
    let groups = data.and_then(|d| d.get("groups")).and_then(Value::as_array);
    let Some(groups) = groups else {
        return Report::Unreadable;
    };
    let mut quotas: Vec<Quota> = Vec::new();
    for group in groups {
        let buckets = group.get("buckets").and_then(Value::as_array);
        for bucket in buckets.into_iter().flatten() {
            let off = bucket.get("disabled").and_then(Value::as_bool) == Some(true);
            let (Some(window), Some(used), false) = (agy_window(bucket), agy_used(bucket), off)
            else {
                continue;
            };
            let label = antigravity_group(group, bucket);
            let known = |q: &Quota| q.group == label && q.window == window;
            if quotas.iter().any(known) {
                continue;
            }
            quotas.push(Quota {
                group: label,
                window,
                used,
                reset: field(bucket, &["reset_time", "resetTime"])
                    .and_then(Value::as_str)
                    .and_then(parse_iso8601_unix)
                    .filter(|at| *at > 0),
            });
        }
    }
    Report::from_quotas(UsageSnapshot::new(None, quotas))
}

fn agy_window(bucket: &Value) -> Option<Window> {
    let seconds = match bucket.get("window").and_then(Value::as_str) {
        Some("5h") => FIVE_HOURS,
        Some("weekly") => ONE_WEEK,
        Some(_) => return None,
        // 沒有寫時段：看識別碼的結尾
        None => match field(bucket, &["id", "bucketId", "bucket_id"])?.as_str()? {
            id if id.ends_with("-5h") => FIVE_HOURS,
            id if id.ends_with("-weekly") => ONE_WEEK,
            _ => return None,
        },
    };
    Some(Window::Seconds(seconds))
}

fn agy_used(bucket: &Value) -> Option<u8> {
    let names = ["remaining_fraction", "remainingFraction"];
    let left = field(bucket, &names).or_else(|| {
        let inner = bucket.get("remaining")?;
        field(inner, &names).or_else(|| {
            let case = inner.get("case").and_then(Value::as_str)?;
            inner.get("value").filter(|_| names.contains(&case))
        })
    })?;
    let left = left.as_f64().filter(|left| (0.0..=1.0).contains(left))?;
    percent((1.0 - left) * 100.0)
}

/// Claude Code 的串流輸出：一行一個 JSON，用量在某一則 `assistant` 訊息的 `usage_report`；
/// 沒有這個欄位時讀同一次回覆的文字報告。
pub(super) fn claude_code(text: &str) -> Report {
    let mut understood = false;
    let mut written = String::new();
    for line in text.lines() {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let kind = message.get("type").and_then(Value::as_str);
        if kind == Some("result") {
            understood = true;
            push_line(&mut written, message.get("result"));
            continue;
        }
        if kind != Some("assistant") {
            continue;
        }
        let error = message.get("error").and_then(Value::as_str);
        if matches!(
            error,
            Some("authentication_failed" | "oauth_org_not_allowed")
        ) {
            return Report::SignedOut;
        }
        let limits = message
            .pointer("/usage_report/rate_limits")
            .filter(|r| r.get("limits").is_some_and(Value::is_array));
        if let Some(usage) = limits.and_then(|r| parse_claude_usage(&r.to_string())) {
            return Report::Usage(usage);
        }
        let parts = message
            .pointer("/message/content")
            .and_then(Value::as_array);
        for part in parts.into_iter().flatten() {
            push_line(&mut written, part.get("text"));
        }
    }
    match claude_text(&written) {
        Report::Nothing if !understood => Report::Unreadable,
        report => report,
    }
}

fn push_line(out: &mut String, text: Option<&Value>) {
    if let Some(text) = text.and_then(Value::as_str) {
        out.push_str(text);
        out.push('\n');
    }
}

/// Claude Code 用量畫面上的文字；重置時間以這台電腦的時區換算。
pub(super) fn claude_screen(text: &str, clock: &Clock) -> Report {
    claude_limits(text, Some(clock))
}

/// 標題底下最多看幾行。
const HEADING_REACH: usize = 12;

/// Claude Code 的文字用量報告：「Current session」是五小時，「Current week (all models)」是每週；
/// 單一模型的每週額度不是整體額度。`-p` 的文字沒有保證重置時間的格式，不採用（沒有 `clock`）。
fn claude_text(text: &str) -> Report {
    claude_limits(text, None)
}

fn claude_limits(text: &str, clock: Option<&Clock>) -> Report {
    // 這一段是「哪些用法占了多少」，裡面的百分比不是額度
    let lower = text.to_lowercase().replace('\u{2019}', "'");
    let report = lower
        .split("what's contributing to your")
        .next()
        .unwrap_or_default();
    let mut quotas: Vec<Quota> = Vec::new();
    let mut open: Option<(u64, usize)> = None;
    // 百分比已經讀到、還沒看到重置時間的那一項
    let mut undated = false;
    for line in report.lines() {
        let line = line.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
        let rest = if let Some(rest) = line.strip_prefix("current session") {
            open = Some((FIVE_HOURS, HEADING_REACH));
            undated = false;
            rest
        } else if let Some(rest) = line.strip_prefix("current week") {
            let scope = rest.trim_start();
            let all = !scope.starts_with('(') || scope.starts_with("(all models)");
            open = all.then_some((ONE_WEEK, HEADING_REACH));
            undated = false;
            rest
        } else {
            line
        };
        if let Some((clock, quota)) = clock.zip(quotas.last_mut()).filter(|_| undated) {
            let Window::Seconds(window) = quota.window else {
                continue;
            };
            quota.reset = reset_time::parse(rest, window, clock);
            undated = quota.reset.is_none();
        }
        let Some((seconds, left)) = open else {
            continue;
        };
        if let Some(used) = used_percent(rest) {
            let window = Window::Seconds(seconds);
            if !quotas.iter().any(|q| q.window == window) {
                quotas.push(Quota::plain(window, used, None));
                undated = true;
            }
            open = None;
        } else {
            open = left.checked_sub(1).map(|left| (seconds, left));
        }
    }
    if !quotas.is_empty() {
        return Report::from_quotas(UsageSnapshot::new(None, quotas));
    }
    if report.contains("failed to load usage data") {
        if report.contains("token_expired") || report.contains("authentication_error") {
            return Report::SignedOut;
        }
        if report.contains("rate_limit_error") {
            return Report::Busy;
        }
    }
    let notice = report.contains("currently using your subscription")
        && report.contains("claude code usage");
    if notice {
        Report::Hidden
    } else {
        Report::Nothing
    }
}

/// `37% used` 或 `63% left`；沒有寫是哪一種就不採用。
fn used_percent(line: &str) -> Option<u8> {
    let (before, after) = line.split_once('%')?;
    let start = before
        .rfind(|c: char| !(c.is_ascii_digit() || c == '.'))
        .map_or(0, |at| {
            at + before[at..].chars().next().map_or(1, char::len_utf8)
        });
    let value = before[start..].parse::<f64>().ok()?;
    if !(0.0..=100.0).contains(&value) {
        return None;
    }
    let says = |words: &[&str]| words.iter().any(|word| after.contains(word));
    if says(&["used", "spent", "consumed"]) {
        percent(value)
    } else if says(&["left", "remaining", "available"]) {
        percent(100.0 - value)
    } else {
        None
    }
}

/// Codex app-server 的 `account/rateLimits/read`：`rateLimits` 是主要額度，`usedPercent` 是已用。
pub(super) fn codex(result: &Value) -> Report {
    let Some(limits) = field(result, &["rateLimits", "rate_limits"]).filter(|l| l.is_object())
    else {
        return Report::Unreadable;
    };
    let quotas = ["primary", "secondary"].iter().filter_map(|name| {
        let window = limits.get(name).filter(|w| w.is_object())?;
        let used = field(window, &["usedPercent", "used_percent"])?.as_f64()?;
        let minutes = field(window, &["windowDurationMins", "window_duration_mins"])
            .and_then(Value::as_u64)
            .filter(|m| *m > 0);
        let reset = field(window, &["resetsAt", "resets_at"]).and_then(Value::as_u64);
        Some(Quota::plain(
            minutes.map_or(Window::Unknown, |m| Window::Seconds(m.saturating_mul(60))),
            percent(used)?,
            reset.filter(|at| *at > 0),
        ))
    });
    let plan = field(limits, &["planType", "plan_type"])
        .and_then(Value::as_str)
        .and_then(chatgpt_plan_name)
        .map(str::to_string);
    Report::from_quotas(UsageSnapshot::new(plan, quotas.collect()))
}

/// `arkcli usage plan`：每個訂閱一段，各有 5 小時、每週與每月。身分資料（`viewer`）只看有沒有登入。
pub(super) fn arkcli(text: &str) -> Report {
    let parsed = serde_json::from_str::<Value>(text).unwrap_or_default();
    if parsed
        .pointer("/viewer/auth_method")
        .and_then(Value::as_str)
        == Some("none")
    {
        return Report::SignedOut;
    }
    let Some(items) = parsed.get("items").and_then(Value::as_array) else {
        return Report::Unreadable;
    };
    let mut quotas: Vec<Quota> = Vec::new();
    let mut plan = None;
    for item in items {
        let periods = item.get("periods").and_then(Value::as_array);
        let on = item.get("subscribed").and_then(Value::as_bool) == Some(true);
        let Some(periods) = periods.filter(|_| on && item.get("error").is_none()) else {
            continue;
        };
        let group = match item.get("product").and_then(Value::as_str) {
            Some(name) if name.starts_with("agent-plan") => "Agent",
            Some(name) if name.starts_with("coding-plan") => "Coding",
            _ => continue,
        };
        let tier = item.get("tier").and_then(Value::as_str);
        plan = plan.or_else(|| tier.map(str::to_string));
        for period in periods {
            let seconds = match period.get("label").and_then(Value::as_str) {
                Some("5h" | "session") => FIVE_HOURS,
                Some("weekly") => ONE_WEEK,
                Some("monthly") => ONE_MONTH,
                _ => continue,
            };
            let used = period.get("percent").and_then(Value::as_f64);
            let Some(used) = used.filter(|p| *p >= 0.0).and_then(percent) else {
                continue;
            };
            let window = Window::Seconds(seconds);
            if quotas
                .iter()
                .any(|q| q.group == group && q.window == window)
            {
                continue;
            }
            quotas.push(Quota {
                group: group.to_string(),
                window,
                used,
                reset: period
                    .get("reset_at")
                    .and_then(Value::as_str)
                    .and_then(parse_iso8601_unix),
            });
        }
    }
    // 只有一種方案：不必寫是哪一種
    if quotas.windows(2).all(|pair| pair[0].group == pair[1].group) {
        for quota in &mut quotas {
            quota.group.clear();
        }
    }
    let snapshot = UsageSnapshot::new(None, quotas);
    Report::from_quotas(snapshot.map(|s| s.with_plan(plan.as_deref().unwrap_or_default())))
}

/// `muse usage --json`：`allowance` 的 `window`（5 小時）與 `weekly`。
pub(super) fn muse(text: &str) -> Report {
    let parsed = serde_json::from_str::<Value>(text).unwrap_or_default();
    if parsed.get("schemaVersion").and_then(Value::as_u64) != Some(1) {
        return Report::Unreadable;
    }
    let quotas = [("window", FIVE_HOURS), ("weekly", ONE_WEEK)];
    let quotas = quotas.iter().filter_map(|(name, seconds)| {
        let part = parsed.pointer(&format!("/allowance/{name}"))?;
        let used = part.get("usedPercent")?.as_f64()?;
        let used = (0.0..=100.0).contains(&used).then_some(used)?;
        let reset = part.get("resetsAtMs").and_then(Value::as_u64);
        Some(Quota::plain(
            Window::Seconds(*seconds),
            percent(used)?,
            reset.map(|ms| ms / 1000).filter(|at| *at > 0),
        ))
    });
    let tier = parsed.pointer("/allowance/tier").and_then(Value::as_str);
    let snapshot = UsageSnapshot::new(None, quotas.collect());
    Report::from_quotas(snapshot.map(|s| s.with_plan(tier.unwrap_or_default())))
}

#[cfg(test)]
#[path = "reports_tests.rs"]
mod tests;
