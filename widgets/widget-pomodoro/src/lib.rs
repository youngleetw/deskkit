//! 官方內建小工具：專注番茄鐘 / 倒數計時器（對照 `MiniDock` 專注模式與計時器工具；對應 `BW-09`）。
//!
//! 零系統遙測權限需求；待機/暫停狀態下 `on_wakeup` 永遠回傳 `false`（0% 重繪負擔），
//! 僅在計時運行中每秒遞減並重繪進度。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use std::fmt::Write;

use deskkit_sdk::{FrameContext, SemanticColor, UiNode, Widget, WidgetSize};

/// 番茄鐘階段模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PomodoroPhase {
    /// 專注工作（25 分鐘）
    Focus,
    /// 短休息（5 分鐘）
    ShortBreak,
    /// 長休息（15 分鐘）
    LongBreak,
}

impl PomodoroPhase {
    const fn duration_secs(self) -> u32 {
        match self {
            Self::Focus => 25 * 60,
            Self::ShortBreak => 5 * 60,
            Self::LongBreak => 15 * 60,
        }
    }

    const fn icon(self) -> &'static str {
        match self {
            Self::Focus => "flame",
            Self::ShortBreak | Self::LongBreak => "coffee",
        }
    }

    const fn color(self) -> SemanticColor {
        match self {
            Self::Focus => SemanticColor::Accent,
            Self::ShortBreak => SemanticColor::Success,
            Self::LongBreak => SemanticColor::Warning,
        }
    }

    const fn next(self) -> Self {
        match self {
            Self::Focus => Self::ShortBreak,
            Self::ShortBreak => Self::LongBreak,
            Self::LongBreak => Self::Focus,
        }
    }
}

/// 專注番茄鐘小工具實例狀態。
#[derive(Debug)]
pub struct PomodoroWidget {
    phase: PomodoroPhase,
    remaining_secs: u32,
    running: bool,
    last_tick_ms: Option<u64>,
    completed_sessions: u32,
}

impl Default for PomodoroWidget {
    fn default() -> Self {
        Self {
            phase: PomodoroPhase::Focus,
            remaining_secs: PomodoroPhase::Focus.duration_secs(),
            running: false,
            last_tick_ms: None,
            completed_sessions: 0,
        }
    }
}

impl PomodoroWidget {
    /// 目前階段剩餘秒數。
    #[must_use]
    pub const fn remaining_secs(&self) -> u32 {
        self.remaining_secs
    }

    /// 是否正在倒數計時。
    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.running
    }

    /// 已完成的專注番茄數。
    #[must_use]
    pub const fn completed_sessions(&self) -> u32 {
        self.completed_sessions
    }

    fn progress_ratio(&self) -> f32 {
        let total = self.phase.duration_secs().max(1);
        let elapsed = total.saturating_sub(self.remaining_secs);
        #[allow(clippy::cast_precision_loss)]
        {
            (elapsed as f32 / total as f32).clamp(0.0, 1.0)
        }
    }

    fn format_mm_ss(&self) -> String {
        let mins = self.remaining_secs / 60;
        let secs = self.remaining_secs % 60;
        format!("{mins:02}:{secs:02}")
    }

    fn session_dots(&self) -> String {
        let filled = usize::try_from(self.completed_sessions % 4).unwrap_or(0);
        let cycles = self.completed_sessions / 4;
        let mut s = String::with_capacity(16);
        for i in 0..4 {
            if i > 0 {
                s.push(' ');
            }
            if i < filled || (filled == 0 && cycles > 0) {
                s.push('●');
            } else {
                s.push('○');
            }
        }
        if cycles > 0 {
            let _ = write!(s, " ×{cycles}");
        }
        s
    }
    fn apply_config(&mut self, config: &str) {
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim() == "phase" {
                    let target = match v.trim() {
                        "1" | "short_break" => PomodoroPhase::ShortBreak,
                        "2" | "long_break" => PomodoroPhase::LongBreak,
                        _ => PomodoroPhase::Focus,
                    };
                    if target != self.phase {
                        self.phase = target;
                        self.running = false;
                        self.remaining_secs = self.phase.duration_secs();
                        self.last_tick_ms = None;
                    }
                }
            }
        }
    }
}

impl Widget for PomodoroWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.pomodoro"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        if !self.running {
            self.last_tick_ms = Some(timestamp_ms);
            return false;
        }

        let Some(prev_ms) = self.last_tick_ms else {
            self.last_tick_ms = Some(timestamp_ms);
            return false;
        };

        let elapsed_secs = u32::try_from(timestamp_ms.saturating_sub(prev_ms) / 1_000).unwrap_or(0);
        if elapsed_secs == 0 {
            return false;
        }
        self.last_tick_ms = Some(prev_ms + u64::from(elapsed_secs) * 1_000);

        if elapsed_secs >= self.remaining_secs {
            if self.phase == PomodoroPhase::Focus {
                self.completed_sessions = self.completed_sessions.saturating_add(1);
                self.phase = if self.completed_sessions % 4 == 0 {
                    PomodoroPhase::LongBreak
                } else {
                    PomodoroPhase::ShortBreak
                };
            } else {
                self.phase = PomodoroPhase::Focus;
            }
            self.remaining_secs = self.phase.duration_secs();
            self.running = false;
            return true;
        }

        self.remaining_secs = self.remaining_secs.saturating_sub(elapsed_secs);
        true
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "start_pause" => {
                self.running = !self.running;
                if self.running {
                    // 清除舊時間基準，避免暫停期間累積的牆鐘時間一次被扣掉
                    self.last_tick_ms = None;
                }
                true
            }
            "reset" => {
                self.running = false;
                self.remaining_secs = self.phase.duration_secs();
                self.last_tick_ms = None;
                true
            }
            "switch_phase" => {
                self.running = false;
                self.phase = self.phase.next();
                self.remaining_secs = self.phase.duration_secs();
                self.last_tick_ms = None;
                true
            }
            _ => false,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let color = self.phase.color();
        let time_text = self.format_mm_ss();
        let toggle_icon = if self.running { "pause" } else { "play" };
        let phase_icon = self.phase.icon();
        let dots = self.session_dots();

        // macOS 極致簡約設計：以圓環、火焰/咖啡圖示、進度圓點與純圖示播放膠囊取代文字說明
        match ctx.size {
            WidgetSize::Small2x2 => UiNode::VStack {
                gap: 6.0,
                padding: 16.0,
                children: vec![
                    UiNode::Text {
                        content: format!("[{phase_icon}] {dots}"),
                        size: 12.0,
                        weight: 600,
                        color,
                        tabular_nums: true,
                        ellipsis: true,
                    },
                    UiNode::Spacer,
                    UiNode::Text {
                        content: time_text,
                        size: 32.0,
                        weight: 600,
                        color: SemanticColor::Primary,
                        tabular_nums: true,
                        ellipsis: false,
                    },
                    UiNode::Button {
                        action_id: "start_pause".to_string(),
                        label: String::new(),
                        icon: Some(toggle_icon.to_string()),
                    },
                ],
            },
            WidgetSize::Medium4x2 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => {
                UiNode::HStack {
                    gap: 16.0,
                    padding: 16.0,
                    children: vec![
                        UiNode::RingGauge {
                            label: format!("[{phase_icon}]"),
                            ratio: self.progress_ratio(),
                            value_text: time_text,
                            color,
                        },
                        UiNode::VStack {
                            gap: 10.0,
                            padding: 4.0,
                            children: vec![
                                UiNode::Spacer,
                                UiNode::Text {
                                    content: dots,
                                    size: 13.0,
                                    weight: 500,
                                    color,
                                    tabular_nums: true,
                                    ellipsis: true,
                                },
                                UiNode::Button {
                                    action_id: "start_pause".to_string(),
                                    label: String::new(),
                                    icon: Some(toggle_icon.to_string()),
                                },
                                UiNode::Spacer,
                            ],
                        },
                    ],
                }
            }
        }
    }
}

deskkit_sdk::export_widget!(PomodoroWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::ThemeMode;

    use super::*;

    #[test]
    fn counts_down_pauses_and_advances_sessions() {
        let mut p = PomodoroWidget::default();
        assert!(p.on_init("").is_ok());
        assert!(!p.is_running());
        assert_eq!(p.remaining_secs(), 25 * 60);

        // 暫停狀態不重繪
        assert!(!p.on_wakeup(10_000));
        assert!(!p.on_wakeup(20_000));

        // 開始計時並前進 5 秒
        assert!(p.on_action("start_pause"));
        assert!(p.is_running());
        assert!(!p.on_wakeup(100_000)); // 建立時間基準
        assert!(p.on_wakeup(105_000));
        assert_eq!(p.remaining_secs(), 25 * 60 - 5);

        // 完成整個專注時段後自動切至短休息並累計 1 次完成
        assert!(p.on_wakeup(105_000 + 25 * 60 * 1_000));
        assert_eq!(p.completed_sessions(), 1);
        assert!(!p.is_running());
        assert_eq!(p.remaining_secs(), 5 * 60);

        // 切換與重置動作
        assert!(p.on_action("switch_phase"));
        assert_eq!(p.remaining_secs(), 15 * 60);
        assert!(p.on_action("reset"));

        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        assert!(matches!(p.on_render(&ctx), UiNode::HStack { .. }));
    }
}
