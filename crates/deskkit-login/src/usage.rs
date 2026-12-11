//! 用量結果的解讀與 `ai-usage.json` 的合併寫入。
//!
//! 寫入檔案的只有：已用百分比、重置時間（Unix 秒）、各供應商狀態與更新時間。
#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;

use serde_json::{Map, Value};

use crate::providers::{FieldPaths, Provider, ResetFormat};

/// 單一供應商解析後的額度（缺少的欄位保持 `None`，絕不臆測）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Quota {
    /// 短時段（5 小時）已用百分比
    pub session_pct: Option<u8>,
    /// 每週已用百分比
    pub weekly_pct: Option<u8>,
    /// 短時段重置時間（Unix 秒）
    pub session_reset: Option<u64>,
    /// 每週重置時間（Unix 秒）
    pub weekly_reset: Option<u64>,
}

/// 單一供應商的抓取結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 成功取得至少一項百分比
    Ok(Quota),
    /// 尚未登入（或工作階段已失效）
    SignedOut,
    /// 失敗（短原因代碼，例：`timeout`、`http_500`、`missing_fields`）
    Error(String),
}

impl Outcome {
    /// 寫入 `<provider>_status` 的狀態字串。
    #[must_use]
    pub const fn status(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::SignedOut => "signed_out",
            Self::Error(_) => "error",
        }
    }
}

/// 把 0–100 的數字四捨五入成百分比；非數字、非有限值或負數視為缺失。
fn percent_of(value: Option<&Value>) -> Option<u8> {
    let n = value?.as_f64()?;
    if !n.is_finite() || n < 0.0 {
        return None;
    }
    let rounded = n.min(100.0).round();
    (0u8..=100).find(|candidate| (f64::from(*candidate) - rounded).abs() < 0.5)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn two_digits(bytes: &[u8], at: usize) -> Option<i64> {
    let hi = *bytes.get(at)?;
    let lo = *bytes.get(at + 1)?;
    (hi.is_ascii_digit() && lo.is_ascii_digit())
        .then(|| i64::from(hi - b'0') * 10 + i64::from(lo - b'0'))
}

/// 解析 `YYYY-MM-DDTHH:MM:SS[.小數](Z|±HH:MM)` 為 Unix 秒；格式不符回傳 `None`。
#[must_use]
pub fn parse_iso8601(text: &str) -> Option<u64> {
    let b = text.trim().as_bytes();
    if b.len() < 20 || b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') {
        return None;
    }
    if !matches!(b.get(10), Some(b'T' | b't' | b' '))
        || b.get(13) != Some(&b':')
        || b.get(16) != Some(&b':')
    {
        return None;
    }
    let year = two_digits(b, 0)? * 100 + two_digits(b, 2)?;
    let (month, day) = (two_digits(b, 5)?, two_digits(b, 8)?);
    let (hour, minute, second) = (two_digits(b, 11)?, two_digits(b, 14)?, two_digits(b, 17)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let mut idx = 19;
    if b.get(idx) == Some(&b'.') {
        idx += 1;
        while b.get(idx).is_some_and(u8::is_ascii_digit) {
            idx += 1;
        }
    }
    let offset_secs = match b.get(idx)? {
        b'Z' | b'z' if idx + 1 == b.len() => 0,
        sign @ (b'+' | b'-') if idx + 6 == b.len() && b.get(idx + 3) == Some(&b':') => {
            let secs = two_digits(b, idx + 1)? * 3_600 + two_digits(b, idx + 4)? * 60;
            if *sign == b'+' { secs } else { -secs }
        }
        _ => return None,
    };
    let local = days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second;
    u64::try_from(local - offset_secs).ok()
}

/// 合理的 Unix 秒範圍（2020–2100），用來擋掉毫秒或亂數。
const fn plausible_epoch(secs: u64) -> bool {
    secs >= 1_577_836_800 && secs < 4_102_444_800
}

fn reset_of(value: Option<&Value>, format: ResetFormat) -> Option<u64> {
    let secs = match format {
        ResetFormat::Iso8601 => parse_iso8601(value?.as_str()?)?,
        ResetFormat::UnixSeconds => value?.as_u64()?,
    };
    plausible_epoch(secs).then_some(secs)
}

/// 把腳本投影出的欄位值轉成額度；兩項百分比都缺失時回傳 `missing_fields` 錯誤。
#[must_use]
pub fn interpret(fields: &FieldPaths, values: &Map<String, Value>) -> Outcome {
    let quota = Quota {
        session_pct: percent_of(values.get(fields.session_pct)),
        weekly_pct: percent_of(values.get(fields.weekly_pct)),
        session_reset: reset_of(values.get(fields.session_reset), fields.reset_format),
        weekly_reset: reset_of(values.get(fields.weekly_reset), fields.reset_format),
    };
    if quota.session_pct.is_none() && quota.weekly_pct.is_none() {
        Outcome::Error("missing_fields".to_string())
    } else {
        Outcome::Ok(quota)
    }
}

fn set_or_remove(map: &mut Map<String, Value>, key: String, value: Option<u64>) {
    match value {
        Some(v) => {
            map.insert(key, Value::from(v));
        }
        None => {
            map.remove(&key);
        }
    }
}

/// 把一批結果套用到既有的 JSON 物件（保留其他鍵）。
///
/// 成功時覆寫該供應商的百分比與重置時間；未登入或失敗時**不動既有數值**，只更新狀態。
pub fn apply_results(
    map: &mut Map<String, Value>,
    results: &[(&Provider, Outcome)],
    now_unix_secs: u64,
) {
    for (provider, outcome) in results {
        let id = provider.id;
        map.insert(format!("{id}_status"), Value::from(outcome.status()));
        map.insert(format!("{id}_checked_at"), Value::from(now_unix_secs));
        match outcome {
            Outcome::Ok(quota) => {
                if let Some(pct) = quota.session_pct {
                    map.insert(format!("{id}_session"), Value::from(pct));
                }
                if let Some(pct) = quota.weekly_pct {
                    map.insert(format!("{id}_weekly"), Value::from(pct));
                }
                set_or_remove(map, format!("{id}_session_resets_at"), quota.session_reset);
                set_or_remove(map, format!("{id}_weekly_resets_at"), quota.weekly_reset);
                map.insert(format!("{id}_updated_at"), Value::from(now_unix_secs));
                map.remove(&format!("{id}_error"));
            }
            Outcome::SignedOut => {
                map.remove(&format!("{id}_error"));
            }
            Outcome::Error(reason) => {
                map.insert(format!("{id}_error"), Value::from(reason.as_str()));
            }
        }
    }
    map.insert("updated_at".to_string(), Value::from(now_unix_secs));
}

/// 把結果合併寫入 `ai-usage.json`（先寫暫存檔再原子替換）。
///
/// # Errors
/// 目錄建立、序列化或寫入失敗時回傳錯誤訊息。
pub fn merge_into_file(
    path: &Path,
    results: &[(&Provider, Outcome)],
    now_unix_secs: u64,
) -> Result<(), String> {
    let mut map = match fs::read_to_string(path) {
        Ok(raw) => {
            if let Ok(Value::Object(existing)) = serde_json::from_str::<Value>(&raw) {
                existing
            } else {
                // 既有檔案不是 JSON 物件：保留一份備份後重新建立，避免默默毀損使用者的檔案
                let _ = fs::copy(path, path.with_extension("json.invalid.bak"));
                Map::new()
            }
        }
        Err(_) => Map::new(),
    };
    apply_results(&mut map, results, now_unix_secs);
    let text = serde_json::to_string_pretty(&Value::Object(map))
        .map_err(|e| format!("序列化失敗: {e}"))?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建立資料目錄失敗: {e}"))?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, format!("{text}\n")).map_err(|e| format!("寫入暫存檔失敗: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("替換檔案失敗: {e}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{CLAUDE, CODEX};

    #[test]
    fn parses_iso8601_variants() {
        assert_eq!(parse_iso8601("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso8601("2026-01-01T00:00:00Z"), Some(1_767_225_600));
        assert_eq!(
            parse_iso8601("2026-01-01T08:00:00.5+08:00"),
            Some(1_767_225_600)
        );
        assert_eq!(
            parse_iso8601("2025-12-31T19:00:00-05:00"),
            Some(1_767_225_600)
        );
        assert_eq!(parse_iso8601("2024-02-29T12:00:00Z"), Some(1_709_208_000));
        assert_eq!(parse_iso8601("2026-01-01"), None);
        assert_eq!(parse_iso8601("2026-13-01T00:00:00Z"), None);
        assert_eq!(parse_iso8601("2026-01-01T00:00:00"), None);
        assert_eq!(parse_iso8601("tomorrow at noon, maybe"), None);
    }

    #[test]
    fn percent_rounds_clamps_and_rejects() {
        assert_eq!(percent_of(Some(&Value::from(28.6))), Some(29));
        assert_eq!(percent_of(Some(&Value::from(0))), Some(0));
        assert_eq!(percent_of(Some(&Value::from(140))), Some(100));
        assert_eq!(percent_of(Some(&Value::from(-1))), None);
        assert_eq!(percent_of(Some(&Value::from("42"))), None);
        assert_eq!(percent_of(Some(&Value::Null)), None);
        assert_eq!(percent_of(None), None);
    }

    #[test]
    fn reset_rejects_implausible_epochs() {
        assert_eq!(
            reset_of(
                Some(&Value::from(1_767_322_800u64)),
                ResetFormat::UnixSeconds
            ),
            Some(1_767_322_800)
        );
        // 毫秒時間戳不是秒：拒絕而不是猜
        assert_eq!(
            reset_of(
                Some(&Value::from(1_767_322_800_000u64)),
                ResetFormat::UnixSeconds
            ),
            None
        );
        assert_eq!(reset_of(Some(&Value::from(5)), ResetFormat::Iso8601), None);
    }

    #[test]
    fn merge_keeps_foreign_keys_and_never_overwrites_on_failure() {
        let dir = std::env::temp_dir().join(format!("deskkit-login-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("ai-usage.json");
        fs::write(
            &path,
            r#"{"cursor_session": 11, "claude_session": 80, "claude_weekly": 70}"#,
        )
        .unwrap();

        let ok = Outcome::Ok(Quota {
            session_pct: Some(17),
            weekly_pct: None,
            session_reset: Some(1_767_322_800),
            weekly_reset: None,
        });
        merge_into_file(
            &path,
            &[(&CODEX, ok), (&CLAUDE, Outcome::SignedOut)],
            1_767_000_000,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["cursor_session"], 11);
        assert_eq!(v["codex_session"], 17);
        assert_eq!(v["codex_status"], "ok");
        assert_eq!(v["codex_session_resets_at"], 1_767_322_800u64);
        assert!(v.get("codex_weekly").is_none());
        assert_eq!(v["claude_status"], "signed_out");
        assert_eq!(v["claude_session"], 80);
        assert_eq!(v["claude_weekly"], 70);
        assert_eq!(v["updated_at"], 1_767_000_000u64);

        merge_into_file(
            &path,
            &[(&CODEX, Outcome::Error("timeout".to_string()))],
            1_767_000_600,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["codex_status"], "error");
        assert_eq!(v["codex_error"], "timeout");
        assert_eq!(v["codex_session"], 17);
        assert_eq!(v["codex_updated_at"], 1_767_000_000u64);
        assert_eq!(v["codex_checked_at"], 1_767_000_600u64);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_backs_up_unparsable_file() {
        let dir =
            std::env::temp_dir().join(format!("deskkit-login-test-bad-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("ai-usage.json");
        fs::write(&path, "claude_session: 12 (not json)").unwrap();
        merge_into_file(&path, &[(&CLAUDE, Outcome::SignedOut)], 1_767_000_000).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("ai-usage.json.invalid.bak")).unwrap(),
            "claude_session: 12 (not json)"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
