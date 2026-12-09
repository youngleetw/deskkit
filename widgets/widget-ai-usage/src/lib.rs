//! 官方內建小工具：AI 配額監控（參考 `steipete/CodexBar` 重新設計）。
//!
//! 核心設計語彙：
//! - 針對開發者主力 AI 編程平台（Codex / Claude / Cursor / Copilot / Gemini）追蹤雙滾動視窗：**5h Session** 與 **7d Weekly**
//! - 支援 `CodexBar` 招牌「**剩餘可用 %**（綠滿紅空）」與「**已使用 %**」兩種閱讀模式
//! - 支援桌面卡片頂部膠囊一鍵輪替平台（Focus 雙進度條）或切換為多平台總覽條列（Overview）
//! - 隱私優先：不儲存任何帳號密碼，僅讀取本機 `%LOCALAPPDATA%\DeskKit\ai-usage.json` 或 `%USERPROFILE%\.codexbar\usage.json`

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{FrameContext, SemanticColor, UiNode, Widget, WidgetSize, host_open_uri};

/// 顯示佈局模式（對照 `CodexBar` Focus 雙視窗 vs Multi-Provider 總覽）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Focus,
    Overview,
}

/// 配額百分比閱讀模式（對照 `CodexBar` 預設 Remaining vs Used）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MetricMode {
    Remaining,
    Used,
}

#[derive(Debug, Clone, Copy)]
struct ProviderQuota {
    key: &'static str,
    name: &'static str,
    session_used_pct: u8,
    weekly_used_pct: u8,
}

/// `CodexBar` 風格 AI 配額小工具實例狀態。
#[derive(Debug)]
pub struct AiUsageWidget {
    providers: [ProviderQuota; 5],
    active_idx: usize,
    view_mode: ViewMode,
    metric_mode: MetricMode,
    reset_hours: u8,
    last_timestamp_ms: u64,
    last_minute_bucket: u64,
}

impl Default for AiUsageWidget {
    fn default() -> Self {
        Self {
            providers: [
                ProviderQuota {
                    key: "codex",
                    name: "Codex",
                    session_used_pct: 28,
                    weekly_used_pct: 36,
                },
                ProviderQuota {
                    key: "claude",
                    name: "Claude",
                    session_used_pct: 42,
                    weekly_used_pct: 29,
                },
                ProviderQuota {
                    key: "cursor",
                    name: "Cursor",
                    session_used_pct: 16,
                    weekly_used_pct: 38,
                },
                ProviderQuota {
                    key: "copilot",
                    name: "Copilot",
                    session_used_pct: 54,
                    weekly_used_pct: 45,
                },
                ProviderQuota {
                    key: "gemini",
                    name: "Gemini",
                    session_used_pct: 18,
                    weekly_used_pct: 22,
                },
            ],
            active_idx: 0,
            view_mode: ViewMode::Focus,
            metric_mode: MetricMode::Remaining,
            reset_hours: 5,
            last_timestamp_ms: 0,
            last_minute_bucket: 0,
        }
    }
}

impl AiUsageWidget {
    fn apply_config(&mut self, config: &str) {
        for line in config.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let val = v.trim();
            match k.trim() {
                "view_mode" => {
                    self.view_mode = if val == "overview" {
                        ViewMode::Overview
                    } else {
                        ViewMode::Focus
                    };
                }
                "metric_mode" => {
                    self.metric_mode = if val == "used" {
                        MetricMode::Used
                    } else {
                        MetricMode::Remaining
                    };
                }
                "active_provider" => {
                    if let Some(idx) = self.providers.iter().position(|p| p.key == val) {
                        self.active_idx = idx;
                    }
                }
                "codex_session" | "chatgpt_pct" => {
                    if let Ok(n) = val.parse::<u8>() {
                        self.providers[0].session_used_pct = n.min(100);
                    }
                }
                "codex_weekly" => {
                    if let Ok(n) = val.parse::<u8>() {
                        self.providers[0].weekly_used_pct = n.min(100);
                    }
                }
                "claude_session" | "claude_pct" => {
                    if let Ok(n) = val.parse::<u8>() {
                        self.providers[1].session_used_pct = n.min(100);
                    }
                }
                "claude_weekly" => {
                    if let Ok(n) = val.parse::<u8>() {
                        self.providers[1].weekly_used_pct = n.min(100);
                    }
                }
                "cursor_session" => {
                    if let Ok(n) = val.parse::<u8>() {
                        self.providers[2].session_used_pct = n.min(100);
                    }
                }
                "cursor_weekly" => {
                    if let Ok(n) = val.parse::<u8>() {
                        self.providers[2].weekly_used_pct = n.min(100);
                    }
                }
                "copilot_session" | "copilot_pct" => {
                    if let Ok(n) = val.parse::<u8>() {
                        self.providers[3].session_used_pct = n.min(100);
                    }
                }
                "copilot_weekly" => {
                    if let Ok(n) = val.parse::<u8>() {
                        self.providers[3].weekly_used_pct = n.min(100);
                    }
                }
                "gemini_session" | "gemini_pct" => {
                    if let Ok(n) = val.parse::<u8>() {
                        self.providers[4].session_used_pct = n.min(100);
                    }
                }
                "gemini_weekly" => {
                    if let Ok(n) = val.parse::<u8>() {
                        self.providers[4].weekly_used_pct = n.min(100);
                    }
                }
                "reset_hours" => {
                    if let Ok(n) = val.parse::<u8>() {
                        self.reset_hours = n.clamp(1, 24);
                    }
                }
                _ => {}
            }
        }
    }

    /// 依目前閱讀模式將「已用 %」轉換為顯示數值與語意色（`CodexBar` 剩餘模式：綠滿、黃低、紅告急）。
    const fn display_metric(&self, used_pct: u8) -> (u8, SemanticColor) {
        match self.metric_mode {
            MetricMode::Remaining => {
                let left = 100u8.saturating_sub(used_pct);
                let color = if left <= 15 {
                    SemanticColor::Danger
                } else if left <= 35 {
                    SemanticColor::Warning
                } else {
                    SemanticColor::Success
                };
                (left, color)
            }
            MetricMode::Used => {
                let color = if used_pct >= 88 {
                    SemanticColor::Danger
                } else if used_pct >= 70 {
                    SemanticColor::Warning
                } else {
                    SemanticColor::Accent
                };
                (used_pct, color)
            }
        }
    }

    const fn metric_suffix(&self) -> &'static str {
        match self.metric_mode {
            MetricMode::Remaining => "餘",
            MetricMode::Used => "用",
        }
    }

    /// 計算 5h Session 重置倒數（例：`2h 14m`）。
    #[must_use]
    pub fn format_session_reset(&self, timestamp_ms: u64) -> String {
        let period_secs = u64::from(self.reset_hours.max(1)) * 3_600;
        let now_secs = timestamp_ms / 1_000;
        let remain_secs = period_secs - (now_secs % period_secs);
        let hrs = remain_secs / 3_600;
        let mins = (remain_secs % 3_600) / 60;
        if hrs > 0 {
            format!("{hrs}h {mins:02}m")
        } else {
            format!("{mins}m")
        }
    }

    /// 計算 7d Weekly 重置倒數（例：`3d 11h`）。
    #[must_use]
    pub fn format_weekly_reset(timestamp_ms: u64) -> String {
        const WEEK_SECS: u64 = 7 * 86_400;
        let now_secs = timestamp_ms / 1_000;
        let remain_secs = WEEK_SECS - (now_secs % WEEK_SECS);
        let days = remain_secs / 86_400;
        let hrs = (remain_secs % 86_400) / 3_600;
        if days > 0 {
            format!("{days}d {hrs}h")
        } else {
            format!("{hrs}h")
        }
    }
}

impl Widget for AiUsageWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.ai-usage"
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
        self.last_timestamp_ms = timestamp_ms;
        let bucket = timestamp_ms / 60_000;
        if bucket == self.last_minute_bucket {
            false
        } else {
            self.last_minute_bucket = bucket;
            true
        }
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "next_provider" => {
                self.active_idx = (self.active_idx + 1) % self.providers.len();
                true
            }
            "sync_local" => {
                let _ = host_open_uri("deskkit-action://ai/sync");
                false
            }
            "reset_cycle" => {
                for p in &mut self.providers {
                    p.session_used_pct = 0;
                }
                true
            }
            _ => false,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let ts = if ctx.timestamp_ms > 0 {
            ctx.timestamp_ms
        } else {
            self.last_timestamp_ms
        };
        let session_reset = self.format_session_reset(ts);
        let weekly_reset = Self::format_weekly_reset(ts);
        let active = self.providers[self.active_idx];
        let (sess_val, sess_col) = self.display_metric(active.session_used_pct);
        let (week_val, week_col) = self.display_metric(active.weekly_used_pct);
        let suffix = self.metric_suffix();

        match ctx.size {
            WidgetSize::Small2x2 => {
                let target = match self.view_mode {
                    ViewMode::Focus => active,
                    ViewMode::Overview => *self
                        .providers
                        .iter()
                        .max_by_key(|p| p.session_used_pct)
                        .unwrap_or(&active),
                };
                let (s_val, s_col) = self.display_metric(target.session_used_pct);
                let (w_val, _) = self.display_metric(target.weekly_used_pct);
                UiNode::VStack {
                    gap: 4.0,
                    padding: 14.0,
                    children: vec![
                        UiNode::RingGauge {
                            label: format!("[spark] {}", target.name),
                            ratio: (f32::from(s_val) / 100.0).clamp(0.0, 1.0),
                            value_text: format!("{s_val}%"),
                            color: s_col,
                        },
                        UiNode::HStack {
                            gap: 4.0,
                            padding: 0.0,
                            children: vec![
                                UiNode::caption(format!("[clock] {session_reset}"), 10.0, true),
                                UiNode::Spacer,
                                UiNode::caption(format!("7d {w_val}%"), 10.0, true),
                            ],
                        },
                    ],
                }
            }
            WidgetSize::Medium4x2 => match self.view_mode {
                ViewMode::Focus => UiNode::VStack {
                    gap: 8.0,
                    padding: 15.0,
                    children: vec![
                        UiNode::HStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: vec![
                                UiNode::Button {
                                    action_id: "next_provider".to_string(),
                                    label: format!(
                                        "{} ({}/{})",
                                        active.name,
                                        self.active_idx + 1,
                                        self.providers.len()
                                    ),
                                    icon: Some("spark".to_string()),
                                },
                                UiNode::Spacer,
                                UiNode::caption(format!("[clock] {session_reset}"), 11.0, true),
                            ],
                        },
                        UiNode::ProgressBar {
                            label: format!("{}h Session", self.reset_hours),
                            ratio: (f32::from(sess_val) / 100.0).clamp(0.0, 1.0),
                            value_text: format!("{sess_val}% {suffix}"),
                            color: sess_col,
                        },
                        UiNode::ProgressBar {
                            label: format!("7d Weekly  ·  {weekly_reset}"),
                            ratio: (f32::from(week_val) / 100.0).clamp(0.0, 1.0),
                            value_text: format!("{week_val}% {suffix}"),
                            color: week_col,
                        },
                    ],
                },
                ViewMode::Overview => {
                    let mut ranked = self.providers;
                    ranked.sort_by_key(|p| std::cmp::Reverse(p.session_used_pct));
                    let mut children = Vec::with_capacity(4);
                    children.push(UiNode::HStack {
                        gap: 8.0,
                        padding: 0.0,
                        children: vec![
                            UiNode::Text {
                                content: "[spark] CodexBar".to_string(),
                                size: 12.0,
                                weight: 600,
                                color: SemanticColor::Accent,
                                tabular_nums: false,
                                ellipsis: true,
                            },
                            UiNode::Spacer,
                            UiNode::caption(format!("[clock] {session_reset}"), 11.0, true),
                        ],
                    });
                    for p in ranked.into_iter().take(3) {
                        let (sv, sc) = self.display_metric(p.session_used_pct);
                        let (wv, _) = self.display_metric(p.weekly_used_pct);
                        children.push(UiNode::ProgressBar {
                            label: p.name.to_string(),
                            ratio: (f32::from(sv) / 100.0).clamp(0.0, 1.0),
                            value_text: format!("{sv}% · 7d {wv}%"),
                            color: sc,
                        });
                    }
                    UiNode::VStack {
                        gap: 6.0,
                        padding: 15.0,
                        children,
                    }
                }
            },
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => {
                let mut children = Vec::with_capacity(8);
                children.push(UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::Button {
                            action_id: "next_provider".to_string(),
                            label: format!(
                                "{} ({}/{})",
                                active.name,
                                self.active_idx + 1,
                                self.providers.len()
                            ),
                            icon: Some("spark".to_string()),
                        },
                        UiNode::Spacer,
                        UiNode::caption(format!("[clock] {session_reset}"), 11.0, true),
                    ],
                });

                // 焦點平台 5h + 7d 雙視窗主儀表
                children.push(UiNode::ProgressBar {
                    label: format!("{}h Session", self.reset_hours),
                    ratio: (f32::from(sess_val) / 100.0).clamp(0.0, 1.0),
                    value_text: format!("{sess_val}% {suffix}"),
                    color: sess_col,
                });
                children.push(UiNode::ProgressBar {
                    label: format!("7d Weekly  ·  {weekly_reset}"),
                    ratio: (f32::from(week_val) / 100.0).clamp(0.0, 1.0),
                    value_text: format!("{week_val}% {suffix}"),
                    color: week_col,
                });

                children.push(UiNode::Spacer);

                // 底部其餘平台 CodexBar 精簡條列總覽
                for (idx, p) in self.providers.iter().enumerate() {
                    if idx == self.active_idx {
                        continue;
                    }
                    let (sv, sc) = self.display_metric(p.session_used_pct);
                    let (wv, _) = self.display_metric(p.weekly_used_pct);
                    children.push(UiNode::ProgressBar {
                        label: p.name.to_string(),
                        ratio: (f32::from(sv) / 100.0).clamp(0.0, 1.0),
                        value_text: format!("{sv}% · 7d {wv}%"),
                        color: sc,
                    });
                }

                UiNode::VStack {
                    gap: 7.0,
                    padding: 15.0,
                    children,
                }
            }
        }
    }
}

deskkit_sdk::export_widget!(AiUsageWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{FlatNodeKind, ThemeMode};

    use super::*;

    #[test]
    fn renders_codexbar_dual_windows_and_switches_providers() {
        let mut w = AiUsageWidget::default();
        assert!(
            w.on_init(
                "view_mode = focus\nmetric_mode = remaining\ncodex_session = 90\ncodex_weekly = 40"
            )
            .is_ok()
        );
        assert!(w.on_wakeup(3_600_000));

        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let flat = w.on_render(&ctx).to_flat_nodes();
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::ProgressBar { label, value_text, color, .. }
                if label.contains("5h Session")
                    && value_text == "10% 餘"
                    && *color == SemanticColor::Danger
        )));
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::ProgressBar { label, value_text, .. }
                if label.contains("7d Weekly") && value_text == "60% 餘"
        )));

        // 點擊切換至下一個平台（Codex -> Claude）
        assert!(w.on_action("next_provider"));
        assert_eq!(w.active_idx, 1);

        // 重置本週期 Session 計數
        assert!(w.on_action("reset_cycle"));
        assert_eq!(w.providers[0].session_used_pct, 0);
    }
}
