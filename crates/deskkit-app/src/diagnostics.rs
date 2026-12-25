//! 「匯出診斷包」（`R-09`）：把問題回報需要的資訊收成一個資料夾，放到使用者選的位置。
//!
//! 內容**只有**兩類，皆由本模組產生或逐行過濾：
//! - `summary.txt`：DeskKit 版本與建置類型、Windows 組建、已安裝套件清單（ID／版本／來源）、
//!   探索時被拒絕的套件與原因、已啟用卻未顯示的小工具與原因；
//! - `logs\deskkit*.log`：輪替日誌（只收 [`crate::logging`] 產生的檔名），逐行遮蔽含敏感關鍵字的行，
//!   並把使用者設定檔路徑改寫為 `%USERPROFILE%`。小工具透過 `log-info` / `log-warn` 自行寫入的行
//!   （帶有 `deskkit::widget_log` 標記）內容由第三方決定，一律排除，只在檔尾註明排除筆數。
//!
//! 不讀取、也不複製 `%LOCALAPPDATA%\DeskKit` 下的其他任何東西：權杖、`secrets` 目錄、行事曆快取、
//! 便條內容、`configs\*.toml`（小工具設定值）、`layout.json` 與當機轉儲一律不在診斷包內。
//! 輸出採資料夾而非 zip：不需要新增壓縮相依，使用者也能在送出前直接檢視每個檔案。

#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::logging::is_rotated_log_name;

/// 含有這些關鍵字（不分大小寫）的日誌行整行遮蔽。
pub const SENSITIVE_LOG_MARKERS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "authorization",
    "bearer",
    "cookie",
    "api_key",
    "apikey",
    "client_id",
    "notes_raw",
    "notes/save",
    "todo/edit",
    "todo_edits_state",
];

/// 取代被遮蔽日誌行的文字。
pub const REDACTED_LINE: &str = "[已遮蔽：此行含有可能敏感的關鍵字]";

/// 排除小工具自行記錄的日誌行後，在檔尾註明的筆數前綴。
pub const WIDGET_LINES_EXCLUDED_NOTE: &str = "[診斷包已排除小工具自行記錄的日誌行] 筆數：";

/// 診斷包摘要中的一個已安裝套件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageLine {
    /// 套件 ID
    pub id: String,
    /// 版本
    pub version: String,
    /// 來源（內建／使用者安裝）
    pub source: String,
}

/// 診斷包摘要中的一個問題項目（被拒絕的套件或未顯示的小工具）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueLine {
    /// 套件 ID
    pub id: String,
    /// 原因
    pub reason: String,
}

/// 產生診斷包所需的資料（由 UI 執行緒收集；匯出在背景執行緒進行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticsReport {
    /// `DeskKit` 版本
    pub app_version: String,
    /// 建置類型（含 JIT 或純 AOT）
    pub build_flavor: String,
    /// Windows 組建編號
    pub os_build: u32,
    /// 產生時間（本機時間文字）
    pub generated_at: String,
    /// 已安裝套件
    pub packages: Vec<PackageLine>,
    /// 探索時被拒絕的套件與原因
    pub rejected: Vec<IssueLine>,
    /// 已啟用卻未顯示（載入失敗、桌面無空位等）的小工具與原因
    pub not_shown: Vec<IssueLine>,
    /// 日誌目錄
    pub log_dir: PathBuf,
    /// 使用者設定檔路徑（`%USERPROFILE%`），出現在文字中時改寫為變數名稱
    pub user_profile: Option<String>,
}

/// 把 UNIX 秒與本機時區偏移轉成 `YYYYMMDD-HHMMSS`（資料夾名稱）與 `YYYY-MM-DD HH:MM:SS`（顯示）。
#[must_use]
pub fn local_timestamp(unix_secs: u64, utc_offset_minutes: i32) -> (String, String) {
    let local = i64::try_from(unix_secs).unwrap_or(0) + i64::from(utc_offset_minutes) * 60;
    let days = local.div_euclid(86_400);
    let secs = local.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    (
        format!("{year:04}{month:02}{day:02}-{h:02}{m:02}{s:02}"),
        format!("{year:04}-{month:02}-{day:02} {h:02}:{m:02}:{s:02}"),
    )
}

/// Howard Hinnant 演算法：UNIX epoch 天數 → 公曆 `(年, 月, 日)`。
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// 把文字中的使用者設定檔路徑（不分英文大小寫）改寫為 `%USERPROFILE%`。
#[must_use]
pub fn mask_user_profile(text: &str, user_profile: Option<&str>) -> String {
    let Some(profile) = user_profile
        .map(|p| p.trim().trim_end_matches(['\\', '/']))
        .filter(|p| p.len() >= 3)
    else {
        return text.to_string();
    };
    let haystack = text.to_ascii_lowercase();
    let needle = profile.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    while let Some(found) = haystack[cursor..].find(&needle) {
        let start = cursor + found;
        out.push_str(&text[cursor..start]);
        out.push_str("%USERPROFILE%");
        cursor = start + needle.len();
    }
    out.push_str(&text[cursor..]);
    out
}

/// 是否為小工具透過 `log-info` / `log-warn` 自行寫入的日誌行（內容由第三方小工具決定，不可信）。
#[must_use]
pub fn is_widget_log_line(line: &str) -> bool {
    line.contains(deskkit_runtime::WIDGET_LOG_TARGET)
        || line.contains(deskkit_runtime::WIDGET_LOG_PREFIX)
}

/// 過濾一行日誌：含敏感關鍵字者整行遮蔽，其餘改寫使用者路徑。
#[must_use]
pub fn redact_log_line(line: &str, user_profile: Option<&str>) -> String {
    let lower = line.to_ascii_lowercase();
    if SENSITIVE_LOG_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return REDACTED_LINE.to_string();
    }
    mask_user_profile(line, user_profile)
}

/// 產生 `summary.txt` 的內容。
#[must_use]
pub fn format_summary(report: &DiagnosticsReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "DeskKit 診斷包");
    let _ = writeln!(out, "產生時間：{}", report.generated_at);
    let _ = writeln!(
        out,
        "DeskKit 版本：{}（{}）",
        report.app_version, report.build_flavor
    );
    let _ = writeln!(out, "Windows 組建：{}", report.os_build);
    let _ = writeln!(out);
    let _ = writeln!(out, "已安裝套件（{} 個）：", report.packages.len());
    for pkg in &report.packages {
        let _ = writeln!(out, "  - {} v{} [{}]", pkg.id, pkg.version, pkg.source);
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "探索時被拒絕的套件（{} 個）：", report.rejected.len());
    for item in &report.rejected {
        let _ = writeln!(out, "  - {}：{}", item.id, item.reason);
    }
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "已啟用但未顯示的小工具（{} 個）：",
        report.not_shown.len()
    );
    for item in &report.not_shown {
        let _ = writeln!(out, "  - {}：{}", item.id, item.reason);
    }
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "本診斷包只含此摘要與 logs 資料夾內的輪替日誌（含敏感關鍵字的行已遮蔽）；"
    );
    let _ = writeln!(
        out,
        "不含權杖、secrets 目錄、便條內容、小工具設定值、版面配置與當機轉儲。"
    );
    mask_user_profile(&out, report.user_profile.as_deref())
}

/// 在 `dest_parent` 下建立 `DeskKit-diagnostics-<stamp>` 資料夾並寫入診斷包；回傳該資料夾路徑。
///
/// # Errors
/// 無法建立資料夾或寫入檔案時回傳 I/O 錯誤（讀不到個別日誌檔只略過，不視為失敗）。
pub fn export_bundle(
    report: &DiagnosticsReport,
    dest_parent: &Path,
    stamp: &str,
) -> io::Result<PathBuf> {
    let base = format!("DeskKit-diagnostics-{stamp}");
    let mut bundle = dest_parent.join(&base);
    let mut suffix = 2;
    while bundle.exists() {
        bundle = dest_parent.join(format!("{base}-{suffix}"));
        suffix += 1;
    }
    let logs_out = bundle.join("logs");
    fs::create_dir_all(&logs_out)?;
    fs::write(bundle.join("summary.txt"), format_summary(report))?;

    if let Ok(entries) = fs::read_dir(&report.log_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // 只收本程式產生的輪替日誌檔；其他檔案（即使放在 logs 內）一律不收
            if !is_rotated_log_name(&name) || !entry.path().is_file() {
                continue;
            }
            let Ok(bytes) = fs::read(entry.path()) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            let mut filtered = String::with_capacity(text.len());
            let mut widget_lines = 0usize;
            for line in text.lines() {
                if is_widget_log_line(line) {
                    widget_lines += 1;
                    continue;
                }
                filtered.push_str(&redact_log_line(line, report.user_profile.as_deref()));
                filtered.push('\n');
            }
            if widget_lines > 0 {
                let _ = writeln!(filtered, "{WIDGET_LINES_EXCLUDED_NOTE}{widget_lines}");
            }
            fs::write(logs_out.join(&name), filtered)?;
        }
    }
    Ok(bundle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("deskkit-diag-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn collect_files(root: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).expect("list").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    out.push(
                        path.strip_prefix(root)
                            .expect("prefix")
                            .to_string_lossy()
                            .replace('\\', "/"),
                    );
                }
            }
        }
        out.sort();
        out
    }

    fn sample_report(log_dir: PathBuf, profile: &str) -> DiagnosticsReport {
        DiagnosticsReport {
            app_version: "0.1.0".into(),
            build_flavor: "WASM AOT + JIT fallback".into(),
            os_build: 26_300,
            generated_at: "2026-12-11 20:00:00".into(),
            packages: vec![PackageLine {
                id: "com.deskkit.notes-todo".into(),
                version: "0.1.0".into(),
                source: "內建套件".into(),
            }],
            rejected: vec![IssueLine {
                id: "com.deskkit.calendar".into(),
                reason: format!("reserved id ({profile}\\AppData\\Local\\DeskKit\\packages)"),
            }],
            not_shown: vec![IssueLine {
                id: "com.example.broken".into(),
                reason: "載入失敗，暫未顯示（詳見除錯日誌）".into(),
            }],
            log_dir,
            user_profile: Some(profile.to_string()),
        }
    }

    /// 模擬真實的 `%LOCALAPPDATA%\DeskKit`：日誌旁邊放著權杖、secrets、便條與設定檔，診斷包都不得包含。
    #[test]
    fn bundle_contains_only_summary_and_filtered_logs() {
        let root = temp_root("bundle");
        let data = root.join("LocalAppData").join("DeskKit");
        let logs = data.join("logs");
        let profile = r"C:\Users\Someone";
        fs::create_dir_all(&logs).expect("mkdir logs");
        fs::write(
            logs.join("deskkit.log"),
            format!(
                "INFO DeskKit framework active packages=21\nDEBUG refresh access_token=SECRET-TOKEN-123\nWARN 小工具載入失敗 path={profile}\\AppData\\Local\\DeskKit\\packages\\x\nINFO dispatch notes/save\\n買牛奶 PRIVATE-NOTE\n 2026-12-11T12:00:00Z  INFO deskkit::widget_log: [widget-log] WIDGET-SAYS-HELLO widget_id=com.example.chatty\n 2026-12-11T12:00:01Z  WARN deskkit::widget_log: [widget-log] 已抑制 3 筆 WIDGET-SUPPRESSED\n"
            ),
        )
        .expect("log");
        fs::write(logs.join("deskkit.1.log"), "INFO older\n").expect("old log");
        fs::write(logs.join("stray-token.txt"), "STRAY-SECRET").expect("stray");
        fs::create_dir_all(data.join("secrets")).expect("secrets");
        fs::write(
            data.join("secrets").join("calendar.bin"),
            "SECRET-TOKEN-456",
        )
        .expect("s");
        fs::create_dir_all(data.join("configs")).expect("configs");
        fs::write(
            data.join("configs").join("com.deskkit.notes-todo.toml"),
            "[values]\nnotes_raw = \"PRIVATE-NOTE 買牛奶\"\n",
        )
        .expect("cfg");
        fs::write(
            data.join("layout.json"),
            "{\"enabled\":[\"PRIVATE-LAYOUT\"]}",
        )
        .expect("l");

        let dest = root.join("export");
        fs::create_dir_all(&dest).expect("dest");
        let report = sample_report(logs.clone(), profile);
        let bundle = export_bundle(&report, &dest, "20261211-200000").expect("export");

        assert_eq!(
            collect_files(&bundle),
            vec!["logs/deskkit.1.log", "logs/deskkit.log", "summary.txt"]
        );
        let mut all_text = String::new();
        for rel in collect_files(&bundle) {
            all_text.push_str(&fs::read_to_string(bundle.join(rel)).expect("read"));
        }
        for forbidden in [
            "SECRET-TOKEN-123",
            "SECRET-TOKEN-456",
            "STRAY-SECRET",
            "PRIVATE-NOTE",
            "買牛奶",
            "PRIVATE-LAYOUT",
            "Someone",
            "WIDGET-SAYS-HELLO",
            "WIDGET-SUPPRESSED",
            "deskkit::widget_log",
        ] {
            assert!(!all_text.contains(forbidden), "bundle leaked {forbidden}");
        }
        let log = fs::read_to_string(bundle.join("logs").join("deskkit.log")).expect("log");
        assert!(log.contains("DeskKit framework active packages=21"));
        assert!(log.contains(&format!("{WIDGET_LINES_EXCLUDED_NOTE}2")));
        assert!(log.contains(REDACTED_LINE));
        assert!(log.contains("%USERPROFILE%\\AppData\\Local\\DeskKit\\packages\\x"));
        let summary = fs::read_to_string(bundle.join("summary.txt")).expect("summary");
        for expected in [
            "DeskKit 版本：0.1.0",
            "Windows 組建：26300",
            "com.deskkit.notes-todo v0.1.0 [內建套件]",
            "com.deskkit.calendar：reserved id (%USERPROFILE%",
            "com.example.broken：載入失敗",
        ] {
            assert!(
                summary.contains(expected),
                "summary missing {expected}:\n{summary}"
            );
        }

        // 同一秒再匯出一次不覆寫前一份
        let second = export_bundle(&report, &dest, "20261211-200000").expect("export again");
        assert_ne!(second, bundle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn export_without_logs_still_writes_summary_and_fails_cleanly_on_bad_destination() {
        let root = temp_root("nologs");
        let report = sample_report(root.join("missing-logs"), r"C:\Users\Someone");
        fs::create_dir_all(&root).expect("root");
        let bundle = export_bundle(&report, &root, "x").expect("export");
        assert_eq!(collect_files(&bundle), vec!["summary.txt"]);
        // 目的地是檔案而不是資料夾：回傳錯誤
        let file_dest = root.join("not-a-dir");
        fs::write(&file_dest, "x").expect("file");
        assert!(export_bundle(&report, &file_dest, "y").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn redaction_rules() {
        assert_eq!(
            redact_log_line("Authorization: Bearer abc", None),
            REDACTED_LINE
        );
        assert_eq!(redact_log_line("client_secret=1", None), REDACTED_LINE);
        assert_eq!(
            redact_log_line(r"open c:\users\ME\x", Some(r"C:\Users\Me\")),
            r"open %USERPROFILE%\x"
        );
        assert_eq!(redact_log_line("plain", Some("C:")), "plain");
    }

    #[test]
    fn timestamps_use_local_offset() {
        // 2026-12-11 12:00:00 UTC，台北 UTC+8
        let (folder, display) = local_timestamp(1_796_990_400, 480);
        assert_eq!(folder, "20261211-200000");
        assert_eq!(display, "2026-12-11 20:00:00");
        assert_eq!(local_timestamp(0, 0).0, "19700101-000000");
    }
}
