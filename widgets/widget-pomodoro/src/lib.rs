//! 官方內建小工具：專注番茄鐘 / 倒數計時器（對照 `MiniDock` 專注模式與計時器工具；對應 `BW-09`）。
//!
//! 零系統遙測權限需求；待機/暫停狀態下 `on_wakeup` 永遠回傳 `false`（0% 重繪負擔），
//! 僅在計時運行中每秒遞減並重繪進度。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PomodoroStyle {
    RingFocus,
    BarMinimal,
    Dashboard,
}

/// 專注番茄鐘小工具實例狀態。
#[derive(Debug)]
pub struct PomodoroWidget {
    phase: PomodoroPhase,
    work_minutes: u32,
    remaining_secs: u32,
    running: bool,
    last_tick_ms: Option<u64>,
    completed_sessions: u32,
    style: PomodoroStyle,
}

impl Default for PomodoroWidget {
    fn default() -> Self {
        Self {
            phase: PomodoroPhase::Focus,
            work_minutes: 25,
            remaining_secs: PomodoroPhase::Focus.duration_secs(),
            running: false,
            last_tick_ms: None,
            completed_sessions: 0,
            style: PomodoroStyle::RingFocus,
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

    const fn current_phase_duration_secs(&self) -> u32 {
        match self.phase {
            PomodoroPhase::Focus => self.work_minutes * 60,
            PomodoroPhase::ShortBreak | PomodoroPhase::LongBreak => self.phase.duration_secs(),
        }
    }

    const fn phase_title(&self) -> &'static str {
        match self.phase {
            PomodoroPhase::Focus => "專注",
            PomodoroPhase::ShortBreak => "短休息",
            PomodoroPhase::LongBreak => "長休息",
        }
    }

    fn progress_ratio(&self) -> f32 {
        let total = self.current_phase_duration_secs().max(1);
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

    /// 四顆完成圓點的狀態（`true` 為已完成）與已完成的整輪數。
    ///
    /// 每四顆番茄為一輪；剛滿一輪時四顆全亮，並以輪數標示累計。
    fn session_dot_states(&self) -> ([bool; 4], u32) {
        let filled = usize::try_from(self.completed_sessions % 4).unwrap_or(0);
        let cycles = self.completed_sessions / 4;
        let mut states = [false; 4];
        for (i, state) in states.iter_mut().enumerate() {
            *state = i < filled || (filled == 0 && cycles > 0);
        }
        (states, cycles)
    }

    /// 四顆完成圓點的顏色：已完成的輪次為強調色、目前進行中（下一個要完成）的輪次為主色、
    /// 其餘為次要色，一眼可看出現在是第幾輪。
    fn session_dot_colors(&self) -> [SemanticColor; 4] {
        let (states, _) = self.session_dot_states();
        let current = states.iter().position(|done| !done);
        let mut colors = [SemanticColor::Secondary; 4];
        for (i, color) in colors.iter_mut().enumerate() {
            if states[i] {
                *color = SemanticColor::Accent;
            } else if current == Some(i) {
                *color = SemanticColor::Primary;
            }
        }
        colors
    }

    /// 完成圓點節點：一律實心圓，已完成為強調色、進行中為主色、未開始為次要色；滿輪後附「×N」。
    fn session_dot_nodes(&self, size: f32) -> Vec<UiNode> {
        let (_, cycles) = self.session_dot_states();
        let mut nodes: Vec<UiNode> = self
            .session_dot_colors()
            .into_iter()
            .map(|color| UiNode::Text {
                content: "\u{25cf}".to_string(),
                size,
                weight: 400,
                color,
                tabular_nums: false,
                ellipsis: false,
            })
            .collect();
        if cycles > 0 {
            nodes.push(UiNode::caption(format!("×{cycles}"), size, true));
        }
        nodes
    }

    /// 內容寬度的完成圓點群組（放在標題列右側）。
    fn session_dots_inline(&self, size: f32) -> UiNode {
        UiNode::HStack {
            gap: 5.0,
            padding: 0.0,
            children: self.session_dot_nodes(size),
        }
    }

    fn apply_config(&mut self, config: &str) {
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "phase" => {
                        let target = match val {
                            "1" | "short_break" => PomodoroPhase::ShortBreak,
                            "2" | "long_break" => PomodoroPhase::LongBreak,
                            _ => PomodoroPhase::Focus,
                        };
                        if target != self.phase {
                            self.phase = target;
                            self.running = false;
                            self.remaining_secs = self.current_phase_duration_secs();
                            self.last_tick_ms = None;
                        }
                    }
                    "work_minutes" => {
                        if let Ok(mins) = val.parse::<u32>() {
                            let clamped = mins.clamp(10, 60);
                            if clamped != self.work_minutes {
                                self.work_minutes = clamped;
                                if self.phase == PomodoroPhase::Focus && !self.running {
                                    self.remaining_secs = self.current_phase_duration_secs();
                                }
                            }
                        }
                    }
                    "display_style" => {
                        self.style = match val {
                            "bar_minimal" => PomodoroStyle::BarMinimal,
                            "dashboard" => PomodoroStyle::Dashboard,
                            _ => PomodoroStyle::RingFocus,
                        };
                    }
                    _ => {}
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
            self.remaining_secs = self.current_phase_duration_secs();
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
                self.remaining_secs = self.current_phase_duration_secs();
                self.last_tick_ms = None;
                true
            }
            "switch_phase" => {
                self.running = false;
                self.phase = self.phase.next();
                self.remaining_secs = self.current_phase_duration_secs();
                self.last_tick_ms = None;
                true
            }
            _ => false,
        }
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 => {
                if self.style == PomodoroStyle::BarMinimal {
                    self.render_medium_bar()
                } else {
                    self.render_medium_ring()
                }
            }
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => self.render_large(),
        }
    }
}

/// 建立純圖示膠囊按鈕。
fn icon_button(action_id: &str, icon: &str) -> UiNode {
    UiNode::Button {
        action_id: action_id.to_string(),
        label: String::new(),
        icon: Some(icon.to_string()),
    }
}

impl PomodoroWidget {
    const fn toggle_icon(&self) -> &'static str {
        if self.running { "pause" } else { "play" }
    }

    /// 階段標題（純文字、不帶前置圖示；13 / 600 主色，階段語意色只用在圓環與進度條）。
    fn title_node(&self) -> UiNode {
        UiNode::Text {
            content: self.phase_title().to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 主操作（播放／暫停）居中、次要操作（重置、切換階段）分列兩側的純圖示控制列。
    ///
    /// 重置用「重新整理」環形箭頭、略過到下一階段用右向箭頭（不借用上一首／下一首圖示）。
    fn transport_buttons(&self) -> Vec<UiNode> {
        vec![
            icon_button("reset", "refresh"),
            icon_button("start_pause", self.toggle_icon()),
            icon_button("switch_phase", "chevron_right"),
        ]
    }

    fn render_small(&self) -> UiNode {
        // 標題列右側為完成圓點（同 4x4）；時間數字以前後彈性間隔垂直置中；
        // 底部一列是與 4x2 / 4x4 相同的三顆操作鈕（重置、播放／暫停、略過），
        // 三顆等寬收窄後剛好排滿整列，左右緣與標題、完成圓點對齊，不讓播放鈕獨自懸在左下角
        UiNode::VStack {
            gap: 2.0,
            padding: 16.0,
            children: vec![
                UiNode::HStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: vec![
                        self.title_node(),
                        UiNode::Spacer,
                        self.session_dots_inline(11.0),
                    ],
                },
                UiNode::Spacer,
                UiNode::Text {
                    content: self.format_mm_ss(),
                    size: 36.0,
                    weight: 500,
                    color: SemanticColor::Primary,
                    tabular_nums: true,
                    ellipsis: false,
                },
                UiNode::Spacer,
                UiNode::HStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: self.transport_buttons(),
                },
            ],
        }
    }

    fn render_medium_ring(&self) -> UiNode {
        // 右欄每一列都靠左（尾端補彈性間隔）：標題、圓點與按鈕列共用同一條左緣
        let leading = |mut children: Vec<UiNode>, gap: f32| {
            children.push(UiNode::Spacer);
            UiNode::HStack {
                gap,
                padding: 0.0,
                children,
            }
        };
        let mut info = vec![
            leading(vec![self.title_node()], 0.0),
            leading(self.session_dot_nodes(18.0), 6.0),
        ];
        if self.style == PomodoroStyle::Dashboard {
            info.push(UiNode::caption(
                format!("已完成 {} 顆番茄", self.completed_sessions),
                11.0,
                true,
            ));
        }
        // 右欄「標題組 + 按鈕列」貼成一組（間距 16）並以前後彈性間隔垂直置中
        let group = vec![
            UiNode::Spacer,
            // 包一層橫列讓標題組只佔內容高度，不參與剩餘空間分配
            UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![UiNode::VStack {
                    gap: 4.0,
                    padding: 0.0,
                    children: info,
                }],
            },
            leading(self.transport_buttons(), 8.0),
            UiNode::Spacer,
        ];
        UiNode::HStack {
            gap: 16.0,
            padding: 16.0,
            children: vec![
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![UiNode::RingGauge {
                        label: String::new(),
                        ratio: self.progress_ratio(),
                        value_text: self.format_mm_ss(),
                        color: self.phase.color(),
                    }],
                },
                UiNode::VStack {
                    gap: 16.0,
                    padding: 0.0,
                    children: group,
                },
            ],
        }
    }

    fn render_medium_bar(&self) -> UiNode {
        let mut hero = vec![
            UiNode::Text {
                content: self.format_mm_ss(),
                size: 36.0,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: true,
                ellipsis: false,
            },
            UiNode::Spacer,
        ];
        hero.extend(self.transport_buttons());
        UiNode::VStack {
            gap: 6.0,
            padding: 16.0,
            children: vec![
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        self.title_node(),
                        UiNode::Spacer,
                        self.session_dots_inline(12.0),
                    ],
                },
                UiNode::Spacer,
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: hero,
                },
                UiNode::ProgressBar {
                    label: String::new(),
                    ratio: self.progress_ratio(),
                    value_text: String::new(),
                    color: self.phase.color(),
                },
            ],
        }
    }

    fn render_large(&self) -> UiNode {
        let mut controls = vec![UiNode::Spacer];
        controls.extend(self.transport_buttons());
        controls.push(UiNode::Spacer);
        UiNode::VStack {
            gap: 12.0,
            padding: 16.0,
            children: vec![
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        self.title_node(),
                        UiNode::Spacer,
                        self.session_dots_inline(12.0),
                    ],
                },
                UiNode::RingGauge {
                    label: String::new(),
                    ratio: self.progress_ratio(),
                    value_text: self.format_mm_ss(),
                    color: self.phase.color(),
                },
                UiNode::HStack {
                    gap: 12.0,
                    padding: 0.0,
                    children: controls,
                },
            ],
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

        // 每種尺寸都是同一組三顆純圖示鈕（重置、播放／暫停、略過）；2x2 的三顆排滿底部一列
        for (size, expected) in [
            (
                WidgetSize::Small2x2,
                &["start_pause", "switch_phase", "reset"][..],
            ),
            (
                WidgetSize::Medium4x2,
                &["start_pause", "switch_phase", "reset"][..],
            ),
            (
                WidgetSize::Large4x4,
                &["start_pause", "switch_phase", "reset"][..],
            ),
        ] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let flat = p.on_render(&ctx).to_flat_nodes();
            if size == WidgetSize::Small2x2 {
                // 底部一列只有三顆按鈕、沒有彈性間隔：不會有按鈕獨自靠左而右側留白
                let row = flat.iter().rev().find_map(|n| match n.kind {
                    deskkit_sdk::FlatNodeKind::Button { .. } => n.parent,
                    _ => None,
                });
                let kids: Vec<_> = flat.iter().filter(|n| n.parent == row).collect();
                assert_eq!(kids.len(), 3);
                assert!(
                    kids.iter()
                        .all(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::Button { .. }))
                );
            }
            for id in expected {
                assert!(
                    flat.iter().any(|n| matches!(
                        &n.kind,
                        deskkit_sdk::FlatNodeKind::Button { action_id, label, icon }
                            if action_id == id && label.is_empty() && icon.is_some()
                    )),
                    "size {size:?} 缺少純圖示鈕 {id}"
                );
            }
        }

        // 標題為純文字階段名稱（不帶前置圖示）13 / 600 主色
        let mut fresh = PomodoroWidget::default();
        assert!(fresh.on_init("").is_ok());
        let medium = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        assert!(
            fresh
                .on_render(&medium)
                .to_flat_nodes()
                .iter()
                .any(|n| matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::Text { content, size, weight, color, .. }
                        if content == "專注"
                            && (*size - 13.0).abs() < 0.01
                            && *weight == 600
                            && *color == SemanticColor::Primary
                ))
        );

        // 待命（尚未開始）時圓環進度為 0（以已進行比例繪製，而非剩餘比例的滿環）
        let mut idle = PomodoroWidget::default();
        assert!(idle.on_init("").is_ok());
        let large = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        assert!(
            idle.on_render(&large)
                .to_flat_nodes()
                .iter()
                .any(|n| matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::RingGauge { ratio, .. } if ratio.abs() < f32::EPSILON
                ))
        );
    }

    #[test]
    fn session_dots_are_solid_and_coloured_by_completion() {
        let mut p = PomodoroWidget::default();
        assert!(p.on_init("").is_ok());
        p.completed_sessions = 2;
        let dots_of = |p: &PomodoroWidget, size: WidgetSize| -> Vec<SemanticColor> {
            p.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes()
                .iter()
                .filter_map(|n| match &n.kind {
                    deskkit_sdk::FlatNodeKind::Text { content, color, .. }
                        if content == "\u{25cf}" =>
                    {
                        Some(*color)
                    }
                    _ => None,
                })
                .collect()
        };
        // 各尺寸皆為四顆實心圓：已完成強調色、進行中的第三輪為主色、其餘次要色
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
        ] {
            assert_eq!(
                dots_of(&p, size),
                [
                    SemanticColor::Accent,
                    SemanticColor::Accent,
                    SemanticColor::Primary,
                    SemanticColor::Secondary
                ],
                "{size:?}"
            );
        }
        // 滿一輪：四顆全亮並標示輪數
        p.completed_sessions = 4;
        assert_eq!(p.session_dot_states(), ([true; 4], 1));
        assert_eq!(
            dots_of(&p, WidgetSize::Medium4x2),
            [SemanticColor::Accent; 4]
        );

        // 尚未完成任何一顆：第一輪為主色
        p.completed_sessions = 0;
        assert_eq!(
            dots_of(&p, WidgetSize::Medium4x2),
            [
                SemanticColor::Primary,
                SemanticColor::Secondary,
                SemanticColor::Secondary,
                SemanticColor::Secondary
            ]
        );

        // 4x2：右欄的標題、圓點與按鈕列都靠左（只有尾端一個彈性間隔）
        let flat = p
            .on_render(&FrameContext::for_size(
                WidgetSize::Medium4x2,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        let leading_rows = flat
            .iter()
            .filter(|row| matches!(row.kind, deskkit_sdk::FlatNodeKind::HStack))
            .filter(|row| {
                let kids: Vec<_> = flat.iter().filter(|n| n.parent == Some(row.id)).collect();
                kids.len() >= 2
                    && !matches!(kids[0].kind, deskkit_sdk::FlatNodeKind::Spacer)
                    && matches!(kids[kids.len() - 1].kind, deskkit_sdk::FlatNodeKind::Spacer)
            })
            .count();
        assert_eq!(leading_rows, 3);
    }
}
