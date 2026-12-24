//! 番茄鐘模式（`pomodoro`）：專注與休息的倒數計時。
//!
//! 零系統遙測權限需求；待機/暫停狀態下 `on_wakeup` 永遠回傳 `false`（0% 重繪負擔），
//! 僅在計時運行中每秒重算剩餘時間並重繪進度。
//!
//! 計時以「結束時間點」為準，連同階段與完成數存在宿主的隔離 KV（[`STATE_KV_KEY`]）：
//! 程式重新啟動或實例重建後從 KV 還原並繼續倒數；期間已過了結束時間點，就照常進入下一階段。
//!
//! 階段結束的提醒（`FP-34`）一律以**宿主排程**送出：計時開始時預約 `phase-end`，暫停、重置、
//! 切換階段時取消。宿主保存排程，卡片被收進堆疊、卸載或程式重新啟動時照樣準時提醒；
//! 小工具在階段結束時**不**另外呼叫 `notify`，排程是唯一來源，不會重複提醒。

#![forbid(unsafe_code)]

mod large;

use deskkit_sdk::{
    CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, ClickAction, ConfigMemory, FONT_SECONDARY_MIN_DIP,
    FlatUiNode, FrameContext, Notification, SemanticColor, UiNode, Urgency, Widget, WidgetSize,
    host_cancel_notification, host_kv_get, host_kv_set, host_schedule_notification,
    time::parse_host_tz,
};

use crate::history::{Clock, DayLog};
use crate::modes::todo::TodoMode;
use crate::shared::{PACKAGE_ID, card_title, centered_text, column, flatten, row};

/// 計時狀態在隔離 KV 中的鍵名。
pub const STATE_KV_KEY: &str = "pomodoro_state";
/// 每天專注分鐘數與番茄數在隔離 KV 中的鍵名。
pub const LOG_KV_KEY: &str = "pomodoro_history";
/// 可被卡片動作改變的設定鍵：只在設定值與上次收到的不同時才套用。
const ACTION_MIRRORED_KEYS: &[&str] = &["phase"];

/// 一個階段最長幾秒：專注時長最多可以設定 60 分鐘。
const MAX_PHASE_SECS: u32 = 60 * 60;
/// 階段結束提醒的排程 id。
pub const PHASE_END_NOTIFICATION_ID: &str = "phase-end";
/// 階段結束提醒逾時多久後不再補發（秒）：睡眠或關機超過 10 分鐘才回來，就不再提醒已經過去的階段。
const PHASE_END_EXPIRES_SECS: u32 = 600;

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

    const fn code(self) -> u8 {
        match self {
            Self::Focus => 0,
            Self::ShortBreak => 1,
            Self::LongBreak => 2,
        }
    }

    const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Focus),
            1 => Some(Self::ShortBreak),
            2 => Some(Self::LongBreak),
            _ => None,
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
pub struct PomodoroMode {
    phase: PomodoroPhase,
    work_minutes: u32,
    remaining_secs: u32,
    running: bool,
    /// 計時中的結束時間點（UNIX ms）；剛按下開始、尚未收到第一次喚醒時為 `None`
    end_ms: Option<u64>,
    completed_sessions: u32,
    style: PomodoroStyle,
    config_memory: ConfigMemory,
    /// 已向宿主預約的階段結束時間點（尚未預約或已交給宿主送出時為 `None`）
    scheduled_end_ms: Option<u64>,
    /// 剛結束的階段：使用者按下任何操作前，標題改為「專注完成」／「休息結束」，
    /// 點通知回到卡片時一眼看得出剛剛發生了什麼
    finished: Option<PomodoroPhase>,
    /// 目前時間與本機時區
    clock: Clock,
    /// 每天的專注紀錄
    log: DayLog,
}

impl Default for PomodoroMode {
    fn default() -> Self {
        Self {
            phase: PomodoroPhase::Focus,
            work_minutes: 25,
            remaining_secs: PomodoroPhase::Focus.duration_secs(),
            running: false,
            end_ms: None,
            completed_sessions: 0,
            style: PomodoroStyle::RingFocus,
            config_memory: ConfigMemory::default(),
            scheduled_end_ms: None,
            finished: None,
            clock: Clock::default(),
            log: DayLog::default(),
        }
    }
}

impl PomodoroMode {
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

    /// 計時中的結束時間點（UNIX ms）。
    #[must_use]
    pub const fn end_ms(&self) -> Option<u64> {
        self.end_ms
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

    /// 標題：剛結束一個階段時是完成提示，否則是目前階段。
    const fn title_text(&self) -> &'static str {
        match self.finished {
            Some(PomodoroPhase::Focus) => "專注完成",
            Some(_) => "休息結束",
            None => self.phase_title(),
        }
    }

    /// 剛結束一個階段時的下一步說明（例如「接下來：短休息 5 分鐘」）。
    fn up_next_caption(&self) -> Option<String> {
        self.finished?;
        Some(format!(
            "接下來：{} {} 分鐘",
            self.phase_title(),
            self.current_phase_duration_secs() / 60
        ))
    }

    const fn phase_title(&self) -> &'static str {
        match self.phase {
            PomodoroPhase::Focus => "專注",
            PomodoroPhase::ShortBreak => "短休息",
            PomodoroPhase::LongBreak => "長休息",
        }
    }

    /// 圓環與進度條的比例：計時中或中途暫停時為「剩餘時間 / 階段總時間」（隨倒數遞減）；
    /// 尚未開始的待命狀態（停在完整時長且未運行）回傳 `0.0`，以底軌空環表示待命，
    /// 避免待命時整圈滿色看起來像「已完成」（Apple Clock Timer 視覺慣例）。
    fn remaining_ratio(&self) -> f32 {
        let total = self.current_phase_duration_secs().max(1);
        if !self.running && self.remaining_secs >= total {
            return 0.0;
        }
        let remaining = self.remaining_secs.min(total);
        #[allow(clippy::cast_precision_loss)]
        {
            (remaining as f32 / total as f32).clamp(0.0, 1.0)
        }
    }

    fn format_mm_ss(&self) -> String {
        let mins = self.remaining_secs / 60;
        let secs = self.remaining_secs % 60;
        format!("{mins:02}:{secs:02}")
    }

    /// 四顆完成圓點的狀態（`true` 為已完成）與已完成的整輪數。
    ///
    /// 每四顆番茄為一輪；剛滿一輪、還在長休息時四顆全亮，回到專注就是新的一輪。
    fn session_dot_states(&self) -> ([bool; 4], u32) {
        let filled = usize::try_from(self.completed_sessions % 4).unwrap_or(0);
        let cycles = self.completed_sessions / 4;
        let full = filled == 0 && cycles > 0 && self.phase != PomodoroPhase::Focus;
        let mut states = [false; 4];
        for (i, state) in states.iter_mut().enumerate() {
            *state = i < filled || full;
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

    /// 四顆完成圓點：已完成為強調色、進行中為主色、未開始為次要色；滿輪後附「×N」。
    fn session_dots(&self, size: f32, with_cycles: bool) -> UiNode {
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
        if with_cycles && cycles > 0 {
            nodes.push(UiNode::Text {
                content: format!("×{cycles}"),
                size: FONT_SECONDARY_MIN_DIP,
                weight: 500,
                color: SemanticColor::Secondary,
                tabular_nums: true,
                ellipsis: false,
            });
        }
        row(4.0, nodes)
    }

    /// 目前輪次（1 起算）：與主色圓點同一顆（目前進行中、下一個要完成的番茄）；
    /// 一組剛滿、四顆全亮時為該組最後一輪。
    fn current_round(&self) -> u32 {
        let (states, _) = self.session_dot_states();
        states
            .iter()
            .position(|done| !done)
            .map_or(ROUNDS_PER_SET, |index| {
                u32::try_from(index).map_or(ROUNDS_PER_SET, |i| i + 1)
            })
    }

    /// 圓點旁的輪次文字（如「第 1/4 輪」）；不加省略號，空間不足時由標題先讓出寬度。
    fn round_caption(&self) -> UiNode {
        UiNode::Text {
            content: format!("第 {}/{ROUNDS_PER_SET} 輪", self.current_round()),
            size: FONT_SECONDARY_MIN_DIP,
            weight: 500,
            color: SemanticColor::Secondary,
            tabular_nums: true,
            ellipsis: false,
        }
    }

    /// 計時狀態的一行說明：剛結束時為下一步，否則為計時中、已暫停或準備開始。
    fn status_text(&self) -> String {
        let minutes = self.current_phase_duration_secs() / 60;
        if let Some(next) = self.up_next_caption() {
            next
        } else if self.running {
            format!("計時中 · 共 {minutes} 分鐘")
        } else if self.remaining_secs < self.current_phase_duration_secs() {
            "已暫停".to_string()
        } else {
            format!("準備開始 · {minutes} 分鐘")
        }
    }

    fn completed_text(&self) -> String {
        format!("已完成 {} 顆番茄", self.completed_sessions)
    }

    /// 套用設定。`phase` 只在設定值與上一次收到的不同時才套用（見 [`ConfigMemory`]）：
    /// 宿主每次推送的都是完整設定，內容沒變的 `phase` 不能把卡片上切換過、正在計時的階段改回去。
    fn apply_config(&mut self, config: &str) -> bool {
        if let Some(offset) = parse_host_tz(config) {
            self.clock.offset_min = Some(offset);
        }
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
        let mut state_changed = false;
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
                            if self.running {
                                self.cancel_phase_end();
                            }
                            self.finished = None;
                            self.phase = target;
                            self.running = false;
                            self.remaining_secs = self.current_phase_duration_secs();
                            self.end_ms = None;
                            state_changed = true;
                        }
                    }
                    "work_minutes" => {
                        if let Ok(mins) = val.parse::<u32>() {
                            let clamped = mins.clamp(10, 60);
                            if clamped != self.work_minutes {
                                self.work_minutes = clamped;
                                if self.phase == PomodoroPhase::Focus && !self.running {
                                    self.remaining_secs = self.current_phase_duration_secs();
                                    state_changed = true;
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
        state_changed
    }

    /// 計時狀態的 KV 表示：`v1;階段;是否計時;剩餘秒數;結束時間點 ms（無則 0）;完成數`。
    #[must_use]
    pub fn persisted_state(&self) -> String {
        format!(
            "v1;{};{};{};{};{}",
            self.phase.code(),
            u8::from(self.running),
            self.remaining_secs,
            self.end_ms.unwrap_or(0),
            self.completed_sessions
        )
    }

    /// 從 KV 還原計時狀態；格式不符時回傳 `false` 並維持原狀。
    pub fn restore_state(&mut self, raw: &str) -> bool {
        let mut parts = raw.trim().split(';');
        if parts.next() != Some("v1") {
            return false;
        }
        let mut next_u64 = || parts.next().and_then(|p| p.trim().parse::<u64>().ok());
        let (Some(phase), Some(running), Some(remaining), Some(end_ms), Some(completed)) =
            (next_u64(), next_u64(), next_u64(), next_u64(), next_u64())
        else {
            return false;
        };
        let Some(phase) = u8::try_from(phase).ok().and_then(PomodoroPhase::from_code) else {
            return false;
        };
        self.phase = phase;
        let total = self.current_phase_duration_secs();
        self.running = running == 1;
        // 計時中的階段維持開始時的長度，之後改了專注時長也一樣
        let longest = if self.running { MAX_PHASE_SECS } else { total };
        self.remaining_secs = u32::try_from(remaining).unwrap_or(total).min(longest);
        self.end_ms = (self.running && end_ms > 0).then_some(end_ms);
        self.completed_sessions = u32::try_from(completed).unwrap_or(0);
        true
    }

    fn persist(&self) {
        let _ = host_kv_set(STATE_KV_KEY, &self.persisted_state());
    }

    /// 目前階段結束時的提醒內容（專注結束後的休息長度依完成數決定）。
    #[must_use]
    pub fn phase_end_notification(&self) -> Notification {
        let (title, body) = if self.phase == PomodoroPhase::Focus {
            let next = if (self.completed_sessions + 1) % 4 == 0 {
                PomodoroPhase::LongBreak
            } else {
                PomodoroPhase::ShortBreak
            };
            (
                "專注結束".to_string(),
                format!("做得好，休息 {} 分鐘吧。", next.duration_secs() / 60),
            )
        } else {
            (
                "休息結束".to_string(),
                "準備好開始下一輪專注了嗎？".to_string(),
            )
        };
        Notification {
            title,
            body,
            urgency: Urgency::TimeSensitive,
            on_click: ClickAction::RevealWidget,
            expires_after_secs: Some(PHASE_END_EXPIRES_SECS),
        }
    }

    /// 計時中、結束時間點還沒到：確定已向宿主預約（同一個時間點只預約一次）。
    fn ensure_phase_end_scheduled(&mut self, now_ms: u64) {
        let Some(end_ms) = self.end_ms.filter(|&end| self.running && end > now_ms) else {
            return;
        };
        if self.scheduled_end_ms == Some(end_ms) {
            return;
        }
        let note = self.phase_end_notification();
        if host_schedule_notification(PHASE_END_NOTIFICATION_ID, end_ms, &note).is_ok() {
            self.scheduled_end_ms = Some(end_ms);
        }
    }

    /// 暫停、重置或切換階段：取消預約（還原後尚未對齊時也取消，宿主可能保存著上次的排程）。
    fn cancel_phase_end(&mut self) {
        self.scheduled_end_ms = None;
        let _ = host_cancel_notification(PHASE_END_NOTIFICATION_ID);
    }

    /// 目前階段結束：專注結束累計一顆番茄並進入休息，休息結束回到專注；停止計時。
    /// 專注的紀錄記在結束的那一天（`end_ms`），重新啟動後才發現已結束也一樣。
    fn finish_phase(&mut self, end_ms: u64) {
        self.finished = Some(self.phase);
        if self.phase == PomodoroPhase::Focus {
            self.log.add(self.clock.day_of(end_ms), self.work_minutes);
            let _ = host_kv_set(LOG_KV_KEY, &self.log.to_wire());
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
        self.end_ms = None;
    }
}

impl Widget for PomodoroMode {
    fn id(&self) -> &'static str {
        PACKAGE_ID
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        // 上次執行留下的計時狀態優先於設定裡的起始階段（重新啟動或實例重建後繼續倒數）
        // 還原後的排程在下一次喚醒（有目前時間）時對齊：結束時間點還沒到就重新預約（同鍵覆寫，
        // 不會重複）；已經過了則照常進入下一階段，提醒交給宿主保存的排程，不在這裡補發
        if let Some(raw) = host_kv_get(STATE_KV_KEY) {
            let _ = self.restore_state(&raw);
        }
        if let Some(saved) = host_kv_get(LOG_KV_KEY) {
            self.log = DayLog::from_wire(&saved);
        }
        self.scheduled_end_ms = None;
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        if self.apply_config(config) {
            self.persist();
        }
        Ok(())
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        let new_day = self.clock.tick(timestamp_ms);
        if !self.running {
            return new_day;
        }
        let Some(mut end_ms) = self.end_ms else {
            // 剛按下開始：以這次喚醒的時間定出結束時間點，並請宿主在那時提醒
            self.end_ms = Some(timestamp_ms + u64::from(self.remaining_secs) * 1_000);
            self.persist();
            self.ensure_phase_end_scheduled(timestamp_ms);
            return false;
        };
        if timestamp_ms >= end_ms {
            // 提醒由宿主的排程送出（已到期，宿主正在或已經送出）：只忘掉預約，不取消
            self.scheduled_end_ms = None;
            self.finish_phase(end_ms);
            self.persist();
            return true;
        }
        let secs_to = |end: u64| u32::try_from((end - timestamp_ms).div_ceil(1_000));
        if secs_to(end_ms).map_or(true, |left| left > self.remaining_secs) {
            // 剩餘時間只會變少：變多表示系統時間往回調，從目前的剩餘時間接著倒數並改約提醒
            end_ms = timestamp_ms + u64::from(self.remaining_secs) * 1_000;
            self.end_ms = Some(end_ms);
            self.persist();
        }
        self.ensure_phase_end_scheduled(timestamp_ms);
        let left = secs_to(end_ms).unwrap_or(self.remaining_secs);
        if left == self.remaining_secs {
            return new_day;
        }
        self.remaining_secs = left;
        true
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "start_pause" => {
                if self.running {
                    self.cancel_phase_end();
                }
                self.running = !self.running;
                // 開始：結束時間點由下一次喚醒決定；暫停：保留剩餘秒數
                self.end_ms = None;
            }
            "reset" => {
                if self.running {
                    self.cancel_phase_end();
                }
                self.running = false;
                self.remaining_secs = self.current_phase_duration_secs();
                self.end_ms = None;
            }
            "switch_phase" => {
                if self.running {
                    self.cancel_phase_end();
                }
                self.running = false;
                self.phase = self.phase.next();
                self.remaining_secs = self.current_phase_duration_secs();
                self.end_ms = None;
            }
            _ => return false,
        }
        // 任何操作都表示使用者已看過完成提示
        self.finished = None;
        self.persist();
        true
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        flatten(&self.on_render(ctx))
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        self.render_with(ctx, &TodoMode::default())
    }
}

impl PomodoroMode {
    /// 依尺寸與風格排版；高四格的卡片同時列出 `todo` 未完成的項目。
    pub(crate) fn render_with(&self, ctx: &FrameContext, todo: &TodoMode) -> UiNode {
        if let Some(node) = self.render_tall(ctx.size, todo) {
            return node;
        }
        let bar = self.style == PomodoroStyle::BarMinimal;
        match ctx.size {
            WidgetSize::Narrow1x2 if bar => self.render_narrow_bar(),
            WidgetSize::Narrow1x2 => self.render_narrow_ring(),
            WidgetSize::Short2x1 if bar => self.render_short_bar(),
            WidgetSize::Short2x1 => self.render_short_ring(),
            WidgetSize::Small2x2 if bar => self.render_small_bar(),
            WidgetSize::Small2x2 => self.render_small_ring(),
            _ if bar => self.render_medium_bar(),
            _ => self.render_medium_ring(),
        }
    }
}

/// 根直欄或橫列，內距為標準卡片內距。
fn padded(node: UiNode) -> UiNode {
    with_padding(node, CARD_PADDING_DIP)
}

/// 1×2 與 2×1 的根直欄或橫列：內距較小。
fn slim(node: UiNode) -> UiNode {
    with_padding(node, CARD_PADDING_SLIM_DIP)
}

fn with_padding(node: UiNode, padding: f32) -> UiNode {
    match node {
        UiNode::VStack { gap, children, .. } => UiNode::VStack {
            gap,
            padding,
            children,
        },
        UiNode::HStack { gap, children, .. } => UiNode::HStack {
            gap,
            padding,
            children,
        },
        other => other,
    }
}

impl PomodoroMode {
    /// 主鍵圖示：加 `:primary` 後綴，宿主畫成強調色實心膠囊＋白色圖示（卡面上的主要動作）。
    const fn toggle_icon(&self) -> &'static str {
        if self.running {
            "pause:primary"
        } else {
            "play:primary"
        }
    }

    /// 重置、播放／暫停、略過三顆純圖示鍵。
    ///
    /// 兩側次要鍵為固定寬度、無底色；主鍵寬度為 `main_width`，未指定時佔滿其餘寬度。
    fn controls(&self, side: f32, gap: f32, main_width: Option<f32>) -> UiNode {
        let key = |action_id: &str, icon: &str| {
            let button = UiNode::Button {
                action_id: action_id.to_string(),
                label: String::new(),
                icon: Some(icon.to_string()),
            };
            // 大鍵才指定高度；小鍵沿用宿主的標準高度
            if side > STANDARD_KEY_DIP {
                button.with_size_hint(side)
            } else {
                button
            }
        };
        let main = key("start_pause", self.toggle_icon());
        row(
            gap,
            vec![
                key("reset", "refresh:plain").with_width(side),
                match main_width {
                    Some(width) => main.with_width(width),
                    None => main.with_flex_share(1.0),
                },
                key("switch_phase", "next:plain").with_width(side),
            ],
        )
    }

    /// 剩餘時間大字。
    fn time_node(&self, size: f32) -> UiNode {
        UiNode::Text {
            content: self.format_mm_ss(),
            size,
            weight: 500,
            color: SemanticColor::Primary,
            tabular_nums: true,
            ellipsis: false,
        }
    }

    fn progress_bar(&self) -> UiNode {
        UiNode::ProgressBar {
            label: String::new(),
            ratio: self.remaining_ratio(),
            value_text: String::new(),
            color: self.phase.color(),
        }
    }

    fn ring(&self, value_size: f32, stroke: f32) -> UiNode {
        UiNode::RingGauge {
            label: String::new(),
            ratio: self.remaining_ratio(),
            value_text: self.format_mm_ss(),
            color: self.phase.color(),
        }
        .with_value_font_size(value_size)
        .with_stroke_width(stroke)
    }

    /// 標題列：階段在左，輪次在右；2×2 寬度有限，只放圓點，完整保留「專注完成」。
    fn header(&self, with_round: bool) -> UiNode {
        let mut children = vec![card_title(self.title_text()), UiNode::Spacer];
        if with_round {
            children.push(self.round_caption());
        }
        children.push(self.session_dots(DOT_SIZE, with_round));
        row(8.0, children)
    }

    /// 較大的階段標題（圓環版面的右欄）。
    fn phase_heading(&self, size: f32) -> UiNode {
        UiNode::Text {
            content: self.title_text().to_string(),
            size,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    fn secondary(content: String, size: f32) -> UiNode {
        UiNode::Text {
            content,
            size,
            weight: 500,
            color: SemanticColor::Secondary,
            tabular_nums: true,
            ellipsis: true,
        }
    }

    /// 輪次圓點與「第 N/4 輪」，靠左排列。
    fn round_row(&self) -> UiNode {
        row(
            8.0,
            vec![
                self.session_dots(DOT_SIZE, true),
                self.round_caption(),
                UiNode::Spacer,
            ],
        )
    }

    /// 1×2 與 2×1 唯一的操作鍵：開始／暫停（重置與略過在右鍵選單）。
    fn toggle_key(&self, height: f32) -> UiNode {
        UiNode::Button {
            action_id: "start_pause".to_string(),
            label: String::new(),
            icon: Some(self.toggle_icon().to_string()),
        }
        .with_size_hint(height)
    }

    /// 1×2 與 2×1 的小圓環：環內以圖示區分專注與休息，時間寫在環外。
    fn mini_ring(&self, diameter: f32) -> UiNode {
        let icon = match self.phase {
            PomodoroPhase::Focus => "[stopwatch]",
            PomodoroPhase::ShortBreak | PomodoroPhase::LongBreak => "[coffee]",
        };
        UiNode::RingGauge {
            label: String::new(),
            ratio: self.remaining_ratio(),
            value_text: icon.to_string(),
            color: self.phase.color(),
        }
        .with_stroke_width(5.0)
        .with_width(diameter)
    }

    /// 分與秒上下兩行的大數字：直立的窄卡片用（一行放不下夠大的時間）。
    fn stacked_time(&self, size: f32) -> UiNode {
        let digits = |value: u32| UiNode::Text {
            content: format!("[center]{value:02}"),
            size,
            weight: 500,
            color: SemanticColor::Primary,
            tabular_nums: true,
            ellipsis: false,
        };
        column(
            0.0,
            vec![
                digits(self.remaining_secs / 60),
                digits(self.remaining_secs % 60),
            ],
        )
    }

    /// 1×2 圓環版：圓環、時間、階段，最下面是佔滿寬度的開始／暫停鍵。
    fn render_narrow_ring(&self) -> UiNode {
        slim(column(
            0.0,
            vec![
                self.mini_ring(SLIM_RING_DIP),
                UiNode::Spacer,
                centered_text(
                    self.format_mm_ss(),
                    18.0,
                    600,
                    SemanticColor::Primary,
                    false,
                ),
                centered_text(
                    self.title_text(),
                    FONT_SECONDARY_MIN_DIP,
                    500,
                    SemanticColor::Secondary,
                    false,
                ),
                UiNode::Spacer,
                self.toggle_key(SLIM_KEY_DIP),
            ],
        ))
    }

    /// 1×2 大數字版：分與秒上下兩行，其下為進度條與開始／暫停鍵。
    fn render_narrow_bar(&self) -> UiNode {
        slim(column(
            0.0,
            vec![
                centered_text(
                    self.title_text(),
                    FONT_SECONDARY_MIN_DIP,
                    500,
                    SemanticColor::Secondary,
                    false,
                ),
                UiNode::Spacer,
                self.stacked_time(26.0),
                self.progress_bar(),
                UiNode::Spacer,
                self.toggle_key(SLIM_KEY_DIP),
            ],
        ))
    }

    /// 2×1 圓環版：左為圓環，中間為時間與階段，右為開始／暫停鍵。
    fn render_short_ring(&self) -> UiNode {
        slim(row(
            8.0,
            vec![
                self.mini_ring(46.0),
                column(
                    0.0,
                    vec![
                        self.time_node(19.0),
                        Self::secondary(self.title_text().to_string(), FONT_SECONDARY_MIN_DIP),
                    ],
                )
                .with_flex_share(1.0),
                self.toggle_key(SLIM_KEY_DIP).with_width(SLIM_KEY_DIP),
            ],
        ))
    }

    /// 2×1 大數字版：時間與階段同列，其下為進度條，右為開始／暫停鍵。
    fn render_short_bar(&self) -> UiNode {
        // 時間旁只剩三個字寬，完成提示用短句
        let phase = match self.finished {
            Some(PomodoroPhase::Focus) => "完成",
            Some(_) => "結束",
            None => self.phase_title(),
        };
        slim(row(
            8.0,
            vec![
                column(
                    2.0,
                    vec![
                        row(
                            5.0,
                            vec![
                                self.time_node(24.0),
                                UiNode::Spacer,
                                Self::secondary(phase.to_string(), FONT_SECONDARY_MIN_DIP),
                            ],
                        ),
                        self.progress_bar(),
                    ],
                )
                .with_flex_share(1.0),
                self.toggle_key(SLIM_KEY_DIP).with_width(SLIM_KEY_DIP),
            ],
        ))
    }

    /// 2×2 圓環版：圓環取標題列與操作鍵之間的高度。
    fn render_small_ring(&self) -> UiNode {
        padded(column(
            5.0,
            vec![
                self.header(false),
                column(0.0, vec![self.ring(16.0, 6.0)]).with_flex_share(1.0),
                self.controls(30.0, 4.0, None),
            ],
        ))
    }

    /// 剛結束一個階段時，接著要開始的階段（窄欄用，不寫冒號）。
    fn next_phase_text(&self) -> String {
        format!(
            "接下來{} {} 分鐘",
            self.phase_title(),
            self.current_phase_duration_secs() / 60
        )
    }

    /// 2×4 的狀態說明：寬度只有 128 DIP。
    fn column_status(&self) -> UiNode {
        let text = if self.finished.is_some() {
            self.next_phase_text()
        } else {
            self.ends_at().unwrap_or_else(|| self.status_text())
        };
        centered_text(
            text,
            FONT_SECONDARY_MIN_DIP,
            500,
            SemanticColor::Secondary,
            true,
        )
    }

    /// 2×2 大數字版：時間為焦點，其下為進度條與操作鍵。
    fn render_small_bar(&self) -> UiNode {
        padded(column(
            2.0,
            vec![
                self.header(false),
                UiNode::Spacer,
                self.time_node(38.0),
                self.progress_bar(),
                UiNode::Spacer,
                self.controls(30.0, 4.0, None),
            ],
        ))
    }

    /// 4×2 圓環版：圓環用滿卡片高度，右欄為階段、狀態、輪次與操作鍵。
    fn render_medium_ring(&self) -> UiNode {
        let detail = if self.style == PomodoroStyle::Dashboard && self.finished.is_none() {
            self.completed_text()
        } else {
            self.status_text()
        };
        padded(row(
            20.0,
            vec![
                column(0.0, vec![self.ring(30.0, 9.0)]).with_width(MEDIUM_RING_DIP),
                column(
                    3.0,
                    vec![
                        self.phase_heading(15.0),
                        Self::secondary(detail, FONT_SECONDARY_MIN_DIP),
                        UiNode::Spacer,
                        self.round_row(),
                        UiNode::Spacer,
                        self.controls(32.0, 6.0, None),
                    ],
                )
                .with_flex_share(1.0),
            ],
        ))
    }

    /// 4×2 進度條版：時間與操作鍵同列，進度條貼底。
    fn render_medium_bar(&self) -> UiNode {
        padded(column(
            6.0,
            vec![
                self.header(true),
                UiNode::Spacer,
                row(
                    8.0,
                    vec![
                        self.time_node(44.0),
                        UiNode::Spacer,
                        self.controls(32.0, 8.0, Some(72.0)),
                    ],
                ),
                self.progress_bar(),
            ],
        ))
    }
}

/// 宿主純圖示鍵的標準上限高度 (DIP)；更大的鍵需另外指定高度。
const STANDARD_KEY_DIP: f32 = 36.0;
/// 1×2 圓環直徑 (DIP)：卡片扣除左右內距的寬度。
const SLIM_RING_DIP: f32 = 52.0;
/// 1×2 與 2×1 的開始／暫停鍵高度 (DIP)。
const SLIM_KEY_DIP: f32 = 30.0;
/// 完成圓點的字級 (DIP)。
const DOT_SIZE: f32 = 12.0;
/// 4×2 圓環直徑 (DIP)：卡片扣除上下內距的高度。
const MEDIUM_RING_DIP: f32 = 128.0;
/// 每組（長休息前）的番茄數，與四顆完成圓點一致。
const ROUNDS_PER_SET: u32 = 4;

#[cfg(test)]
mod tests;
