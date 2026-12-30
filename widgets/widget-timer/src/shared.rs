//! 三種模式共用的識別碼、時間寫法、文字節點與提醒。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    ClickAction, FlatNodeKind, FlatUiNode, Notification, SemanticColor, UiNode, Urgency,
    host_cancel_notification, host_schedule_notification,
};

/// 套件識別碼。
pub const PACKAGE_ID: &str = "com.deskkit.timer";
/// 最長可以計時多久（23 小時 59 分）。
pub const MAX_SECS: u32 = deskkit_sdk::time_text::MAX_DURATION_SECS;
/// 剩餘時間每次調整的秒數。
pub const STEP_SECS: u32 = 60;
/// 提醒逾時多久後不再補發（秒）：睡眠或關機超過 10 分鐘才回來，就不再提醒已經過去的事。
const NOTICE_EXPIRES_SECS: u32 = 600;

/// 目前顯示的模式（`mode` 設定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimerKind {
    /// 倒數計時（預設）
    #[default]
    Countdown,
    /// 碼錶
    Stopwatch,
    /// 番茄鐘
    Pomodoro,
}

/// 顯示風格（`display_style` 設定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Style {
    /// 圓環（預設）
    #[default]
    Ring,
    /// 大數字
    Number,
}

/// 設定字串裡某個鍵的值；沒有這一行時為 `None`。
#[must_use]
pub fn setting<'a>(config: &'a str, key: &str) -> Option<&'a str> {
    config
        .lines()
        .filter_map(|line| line.split_once('='))
        .find(|(name, _)| name.trim() == key)
        .map(|(_, value)| value.trim())
}

/// 時間寫法：未滿一小時 `MM:SS`，其餘 `H:MM:SS`。
#[must_use]
pub fn clock_text(secs: u32) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// 一段長度的寫法：「25 分鐘」「3 分 30 秒」「1 小時 5 分」。
#[must_use]
pub fn length_text(secs: u32) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    match (h, m, s) {
        (0, 0, s) => format!("{s} 秒"),
        (0, m, 0) => format!("{m} 分鐘"),
        (0, m, s) => format!("{m} 分 {s} 秒"),
        (h, 0, _) => format!("{h} 小時"),
        (h, m, _) => format!("{h} 小時 {m} 分"),
    }
}

/// 窄欄位裡的長度：單一單位寫字（「25 分鐘」「2 小時」），其餘寫成時間（「03:30」「1:30:00」），不會被截斷。
#[must_use]
pub fn short_length(secs: u32) -> String {
    if secs < 60 || secs % 3600 == 0 || (secs < 3600 && secs % 60 == 0) {
        length_text(secs)
    } else {
        clock_text(secs)
    }
}

/// 直欄。
#[must_use]
pub fn column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 橫列。
#[must_use]
pub fn row(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 一行文字；放不下時由引擎省略。
#[must_use]
pub fn label(content: impl Into<String>, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums: true,
        ellipsis: true,
    }
}

/// 不可省略的數值。
#[must_use]
pub fn value(content: impl Into<String>, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums: true,
        ellipsis: false,
    }
}

/// 比例；上限為 0 時為 0。
#[must_use]
pub fn ratio(part: u32, whole: u32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let ratio = part as f32 / whole.max(1) as f32;
    ratio.clamp(0.0, 1.0)
}

/// 展開成扁平節點：容器只佔內容大小，位置完全由 [`crate::canvas`] 的支柱決定；
/// 只有圖示的按鈕補上朗讀名稱。
#[must_use]
pub fn flatten(root: &UiNode) -> Vec<FlatUiNode> {
    let mut flat = root.to_flat_nodes();
    for node in &mut flat {
        match &node.kind {
            FlatNodeKind::VStack | FlatNodeKind::HStack => node.style.flex_grow = 0.0,
            FlatNodeKind::Button {
                action_id,
                label,
                icon,
                ..
            } => {
                let running = icon.as_deref().is_some_and(|i| i.starts_with("pause"));
                if let Some(name) = action_name(action_id, label, running) {
                    node.accessible_label = Some(name);
                }
            }
            _ => {}
        }
    }
    flat
}

/// 按鈕的朗讀名稱。
fn action_name(action_id: &str, label: &str, running: bool) -> Option<String> {
    let name = match action_id {
        "start_pause" if running => "暫停",
        "start_pause" => "開始",
        "reset" => "重設",
        "lap" => "記下時間",
        "switch_phase" => "跳到下一個階段",
        "less" => "減少時間",
        "more" => "增加時間",
        id if id.ends_with("_less") => "縮短時間",
        id if id.ends_with("_more") => "加長時間",
        id if id.starts_with("recent:") => "再計時一次",
        id if id.starts_with("preset:") => return Some(format!("設成 {label} 分鐘")),
        _ => return None,
    };
    Some(name.to_string())
}

/// 在宿主排程的一則提醒；同一個時間點只預約一次。
///
/// 只在 `on_wakeup` 對齊排程：連續按「−」「＋」只改記著的時間點，不會每按一下就重新預約。
#[derive(Debug, Clone, Copy)]
pub struct Reminder {
    id: &'static str,
    at_ms: Option<u64>,
}

impl Reminder {
    /// 排程識別碼為 `id` 的提醒。
    #[must_use]
    pub const fn new(id: &'static str) -> Self {
        Self { id, at_ms: None }
    }

    /// 確定已預約在 `at_ms`。
    pub fn ensure(&mut self, at_ms: u64, note: impl FnOnce() -> (&'static str, String)) {
        if self.at_ms == Some(at_ms) {
            return;
        }
        let (title, body) = note();
        let note = Notification {
            title: title.to_string(),
            body,
            urgency: Urgency::TimeSensitive,
            on_click: ClickAction::RevealWidget,
            expires_after_secs: Some(NOTICE_EXPIRES_SECS),
        };
        if host_schedule_notification(self.id, at_ms, &note).is_ok() {
            self.at_ms = Some(at_ms);
        }
    }

    /// 取消預約（還原後尚未對齊時也取消，宿主可能保存著上次的排程）。
    pub fn cancel(&mut self) {
        self.at_ms = None;
        let _ = host_cancel_notification(self.id);
    }

    /// 已到期，由宿主送出：只忘掉，不取消。
    pub fn forget(&mut self) {
        self.at_ms = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_lengths_read_naturally() {
        assert_eq!(clock_text(0), "00:00");
        assert_eq!(clock_text(3_599), "59:59");
        assert_eq!(clock_text(3_920), "1:05:20");
        assert_eq!(length_text(1_500), "25 分鐘");
        assert_eq!(length_text(210), "3 分 30 秒");
        assert_eq!(length_text(45), "45 秒");
        assert_eq!(length_text(3_600), "1 小時");
        assert_eq!(length_text(5_400), "1 小時 30 分");
        assert_eq!(short_length(1_500), "25 分鐘");
        assert_eq!(short_length(210), "03:30");
        assert_eq!(short_length(7_200), "2 小時");
        assert_eq!(short_length(5_400), "1:30:00");
    }
}
