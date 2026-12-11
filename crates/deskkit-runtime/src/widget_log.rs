//! 小工具日誌（`host-api.log-info` / `log-warn`）的清理與限流。
//!
//! 小工具送來的文字不可信：可能極長、含換行（偽造看起來像宿主寫的日誌行）、含控制字元或
//! 雙向控制字元，或在迴圈內大量呼叫把輪替日誌洗掉。宿主因此：
//!
//! - 每筆最多保留 [`MAX_WIDGET_LOG_CHARS`] 個字元（以字元計，不會切壞 UTF-8），超過的部分捨棄並註明原長；
//! - 換行、定位、其他控制字元與雙向控制字元一律轉義為可見的 `\n`、`\u{..}` 等，整筆必定落地為單行；
//! - 每個小工具每分鐘最多 [`MAX_WIDGET_LOG_LINES_PER_MINUTE`] 筆，超過的只計數，下一個時間窗開始時
//!   記一行「已抑制 N 筆」；
//! - 一律以固定 target [`WIDGET_LOG_TARGET`] 與前綴 [`WIDGET_LOG_PREFIX`] 輸出，診斷包匯出時預設排除這些行。

use std::fmt::Write as _;
use std::time::{Duration, Instant};

/// 小工具來源日誌的 `tracing` target（輸出行內會出現此字串）。
pub const WIDGET_LOG_TARGET: &str = "deskkit::widget_log";
/// 小工具來源日誌訊息的固定前綴。
pub const WIDGET_LOG_PREFIX: &str = "[widget-log]";
/// 單筆小工具日誌保留的最大字元數。
pub const MAX_WIDGET_LOG_CHARS: usize = 512;
/// 每個小工具每分鐘最多記錄的日誌筆數。
pub const MAX_WIDGET_LOG_LINES_PER_MINUTE: u32 = 60;
/// 限流時間窗。
const LOG_WINDOW: Duration = Duration::from_secs(60);

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// 把小工具送來的訊息整理成安全的單行文字（轉義控制字元並截斷）。
#[must_use]
pub fn sanitize_widget_log_message(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_WIDGET_LOG_CHARS + 32));
    let mut truncated = false;
    for (kept, c) in raw.chars().enumerate() {
        if kept >= MAX_WIDGET_LOG_CHARS {
            truncated = true;
            break;
        }
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() || is_bidi_control(c) => {
                let _ = write!(out, "\\u{{{:04x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    if truncated {
        let total = raw.chars().count();
        let _ = write!(out, "…（已截斷，原長 {total} 字元）");
    }
    out
}

/// 一次記錄請求的處置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogAdmission {
    /// 這一筆是否要寫入日誌
    pub emit: bool,
    /// 上一個時間窗被抑制、尚未回報的筆數（大於 0 時呼叫端記一行摘要）
    pub previously_suppressed: u64,
}

/// 單一小工具的日誌限流器（時間由呼叫端傳入，可單元測試）。
#[derive(Debug, Clone, Default)]
pub struct WidgetLogLimiter {
    window_start: Option<Instant>,
    emitted: u32,
    suppressed: u64,
}

impl WidgetLogLimiter {
    /// 決定這一筆是否記錄。
    pub fn admit(&mut self, now: Instant) -> LogAdmission {
        let mut previously_suppressed = 0;
        let expired = self
            .window_start
            .is_none_or(|start| now.saturating_duration_since(start) >= LOG_WINDOW);
        if expired {
            previously_suppressed = std::mem::take(&mut self.suppressed);
            self.window_start = Some(now);
            self.emitted = 0;
        }
        if self.emitted < MAX_WIDGET_LOG_LINES_PER_MINUTE {
            self.emitted += 1;
            LogAdmission {
                emit: true,
                previously_suppressed,
            }
        } else {
            self.suppressed = self.suppressed.saturating_add(1);
            LogAdmission {
                emit: false,
                previously_suppressed,
            }
        }
    }
}

/// 小工具日誌等級。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetLogLevel {
    /// `log-info`
    Info,
    /// `log-warn`
    Warn,
}

/// 經限流與清理後寫出一筆小工具日誌。
pub fn emit_widget_log(
    limiter: &mut WidgetLogLimiter,
    widget_id: &str,
    level: WidgetLogLevel,
    message: &str,
) {
    let admission = limiter.admit(Instant::now());
    if admission.previously_suppressed > 0 {
        tracing::warn!(
            target: WIDGET_LOG_TARGET,
            widget_id,
            suppressed = admission.previously_suppressed,
            "{WIDGET_LOG_PREFIX} 已抑制 {} 筆超過每分鐘 {MAX_WIDGET_LOG_LINES_PER_MINUTE} 筆上限的小工具日誌",
            admission.previously_suppressed
        );
    }
    if !admission.emit {
        return;
    }
    let text = sanitize_widget_log_message(message);
    match level {
        WidgetLogLevel::Info => {
            tracing::info!(target: WIDGET_LOG_TARGET, widget_id, "{WIDGET_LOG_PREFIX} {text}");
        }
        WidgetLogLevel::Warn => {
            tracing::warn!(target: WIDGET_LOG_TARGET, widget_id, "{WIDGET_LOG_PREFIX} {text}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newlines_and_controls_are_escaped_onto_one_line() {
        let out = sanitize_widget_log_message(
            "ok\nINFO deskkit_app: forged line\r\n\ttab\u{7}bell\u{202E}rtl\\x",
        );
        assert!(!out.contains('\n') && !out.contains('\r') && !out.contains('\t'));
        assert_eq!(
            out,
            "ok\\nINFO deskkit_app: forged line\\r\\n\\ttab\\u{0007}bell\\u{202e}rtl\\\\x"
        );
    }

    #[test]
    fn long_messages_are_truncated_on_char_boundaries() {
        let raw = "說".repeat(MAX_WIDGET_LOG_CHARS * 3);
        let out = sanitize_widget_log_message(&raw);
        assert!(out.starts_with(&"說".repeat(MAX_WIDGET_LOG_CHARS)));
        assert!(out.contains(&format!("原長 {} 字元", MAX_WIDGET_LOG_CHARS * 3)));
        assert!(out.chars().count() < MAX_WIDGET_LOG_CHARS + 40);
        assert_eq!(sanitize_widget_log_message("short"), "short");
    }

    #[test]
    fn limiter_caps_lines_per_minute_and_reports_suppressed_once() {
        let mut limiter = WidgetLogLimiter::default();
        let start = Instant::now();
        for _ in 0..MAX_WIDGET_LOG_LINES_PER_MINUTE {
            let adm = limiter.admit(start);
            assert!(adm.emit);
            assert_eq!(adm.previously_suppressed, 0);
        }
        for _ in 0..500 {
            assert!(!limiter.admit(start + Duration::from_secs(30)).emit);
        }
        // 下一個時間窗：先回報一次被抑制的筆數，之後歸零
        let next = limiter.admit(start + LOG_WINDOW);
        assert_eq!(
            next,
            LogAdmission {
                emit: true,
                previously_suppressed: 500
            }
        );
        assert_eq!(
            limiter
                .admit(start + LOG_WINDOW + Duration::from_secs(1))
                .previously_suppressed,
            0
        );
    }
}
