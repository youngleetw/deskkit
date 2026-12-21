//! 官方內建小工具：專注番茄鐘 / 倒數計時器（對照 `MiniDock` 專注模式與計時器工具；對應 `BW-09`）。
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

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    ClickAction, ConfigMemory, FlatNodeKind, FlatUiNode, FrameContext, Notification, SemanticColor,
    UiNode, Urgency, Widget, WidgetSize, host_cancel_notification, host_kv_get, host_kv_set,
    host_schedule_notification,
};

/// 計時狀態在隔離 KV 中的鍵名。
pub const STATE_KV_KEY: &str = "pomodoro_state";
/// 可被卡片動作改變的設定鍵：只在設定值與上次收到的不同時才套用。
const ACTION_MIRRORED_KEYS: &[&str] = &["phase"];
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
pub struct PomodoroWidget {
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
}

impl Default for PomodoroWidget {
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

    /// 四顆完成圓點的顏色：已完成的輪次為強調色、目前進行中（下一個要完成）的輪次為次要色、
    /// 其餘為第三色——整體低亮度，圓點不與時間數字爭奪視覺焦點
    /// （Quiet Glass §4.1 四層階梯與 §6.2 圖示克制）。
    fn session_dot_colors(&self) -> [SemanticColor; 4] {
        let (states, _) = self.session_dot_states();
        let current = states.iter().position(|done| !done);
        let mut colors = [SemanticColor::Tertiary; 4];
        for (i, color) in colors.iter_mut().enumerate() {
            if states[i] {
                *color = SemanticColor::Accent;
            } else if current == Some(i) {
                *color = SemanticColor::Secondary;
            }
        }
        colors
    }

    /// 完成圓點節點：一律實心圓、統一 [`SESSION_DOT_DIP`] 尺寸——已完成為強調色、
    /// 進行中為次要色、未開始為第三色；滿輪後附「×N」。
    fn session_dot_nodes(&self) -> Vec<UiNode> {
        let (_, cycles) = self.session_dot_states();
        let mut nodes: Vec<UiNode> = self
            .session_dot_colors()
            .into_iter()
            .map(|color| UiNode::Text {
                content: "\u{25cf}".to_string(),
                size: SESSION_DOT_DIP,
                weight: 400,
                color,
                tabular_nums: false,
                ellipsis: false,
            })
            .collect();
        if cycles > 0 {
            nodes.push(UiNode::caption(format!("×{cycles}"), SESSION_DOT_DIP, true));
        }
        nodes
    }

    /// 目前輪次（1 起算）：與進行中的次要色圓點同一顆（下一個要完成的番茄）；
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

    /// 圓點旁的輪次文字（次要色 11 DIP，如「第 1/4 輪」）；不加省略號，空間不足時由標題先讓出寬度。
    fn round_caption(&self) -> UiNode {
        UiNode::Text {
            content: format!("第 {}/{ROUNDS_PER_SET} 輪", self.current_round()),
            size: 11.0,
            weight: 500,
            color: SemanticColor::Secondary,
            tabular_nums: true,
            ellipsis: false,
        }
    }

    /// 內容寬度的完成圓點群組（放在標題列右側）；`with_round` 時圓點左側附「第 N/4 輪」。
    fn session_dots_inline(&self, with_round: bool) -> UiNode {
        let dots = UiNode::HStack {
            gap: 4.0,
            padding: 0.0,
            children: self.session_dot_nodes(),
        };
        if !with_round {
            return dots;
        }
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![self.round_caption(), dots],
        }
    }

    /// 套用設定。`phase` 只在設定值與上一次收到的不同時才套用（見 [`ConfigMemory`]）：
    /// 宿主每次推送的都是完整設定，內容沒變的 `phase` 不能把卡片上切換過、正在計時的階段改回去。
    fn apply_config(&mut self, config: &str) -> bool {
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
        self.remaining_secs = u32::try_from(remaining).unwrap_or(total).min(total);
        self.running = running == 1;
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
    fn finish_phase(&mut self) {
        self.finished = Some(self.phase);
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
        self.end_ms = None;
    }
}

impl Widget for PomodoroWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.pomodoro"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        // 上次執行留下的計時狀態優先於設定裡的起始階段（重新啟動或實例重建後繼續倒數）
        // 還原後的排程在下一次喚醒（有目前時間）時對齊：結束時間點還沒到就重新預約（同鍵覆寫，
        // 不會重複）；已經過了則照常進入下一階段，提醒交給宿主保存的排程，不在這裡補發
        if let Some(raw) = host_kv_get(STATE_KV_KEY) {
            let _ = self.restore_state(&raw);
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
        if !self.running {
            return false;
        }
        let Some(end_ms) = self.end_ms else {
            // 剛按下開始：以這次喚醒的時間定出結束時間點，並請宿主在那時提醒
            self.end_ms = Some(timestamp_ms + u64::from(self.remaining_secs) * 1_000);
            self.persist();
            self.ensure_phase_end_scheduled(timestamp_ms);
            return false;
        };
        if timestamp_ms >= end_ms {
            // 提醒由宿主的排程送出（已到期，宿主正在或已經送出）：只忘掉預約，不取消
            self.scheduled_end_ms = None;
            self.finish_phase();
            self.persist();
            return true;
        }
        self.ensure_phase_end_scheduled(timestamp_ms);
        let left = u32::try_from((end_ms - timestamp_ms).div_ceil(1_000)).unwrap_or(u32::MAX);
        let left = left.min(self.current_phase_duration_secs());
        if left == self.remaining_secs {
            return false;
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

    /// 各尺寸：播放／暫停鍵所在格線取較大份數為主鍵膠囊，兩側次要鍵各一份；
    /// 4×4 操作列置中（`1.2 : 1 : 3 : 1 : 1.2`），6×4 雙欄版面左圓環右控制（`1.05 : 1.0`，
    /// 右欄操作列以 `1 : 3 : 1` 排滿右欄）。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        let main_cell = flat
            .iter()
            .find(|n| {
                matches!(
                    &n.kind,
                    FlatNodeKind::Button { action_id, .. } if action_id == "start_pause"
                )
            })
            .and_then(|n| n.parent);
        let mut controls_row = None;
        if let Some(cell) = flat
            .iter_mut()
            .find(|n| main_cell == Some(n.id) && matches!(n.kind, FlatNodeKind::Grid { .. }))
        {
            let ring_medium =
                ctx.size == WidgetSize::Medium4x2 && self.style != PomodoroStyle::BarMinimal;
            cell.style.flex_grow = if ring_medium {
                MEDIUM_MAIN_KEY_SHARES
            } else if ctx.size == WidgetSize::Large4x4 {
                LARGE_MAIN_KEY_SHARES
            } else {
                MAIN_KEY_SHARES
            };
            controls_row = cell.parent;
        }
        if matches!(ctx.size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4) {
            let side_share = if ctx.size == WidgetSize::XLarge6x4 {
                XLARGE_SIDE_SPACER_SHARES
            } else {
                LARGE_SIDE_SPACER_SHARES
            };
            for spacer in flat.iter_mut().filter(|n| {
                controls_row.is_some()
                    && n.parent == controls_row
                    && matches!(n.kind, FlatNodeKind::Spacer)
            }) {
                spacer.style.flex_grow = side_share;
            }
        }
        if let Some(ctrl_id) = controls_row {
            if let Some(ctrl) = flat.iter_mut().find(|n| n.id == ctrl_id) {
                ctrl.style.flex_grow = 0.0;
            }
        }
        // 標題列與輪次圓點橫列不垂直伸展，避免搶走圓環高度或拉爆圓點間距
        if ctx.size == WidgetSize::Large4x4 {
            if let Some(header) = flat
                .iter_mut()
                .find(|n| n.parent == Some(0) && matches!(n.kind, FlatNodeKind::HStack))
            {
                header.style.flex_grow = 0.0;
            }
        }
        if ctx.size == WidgetSize::XLarge6x4 {
            let mut cols = flat
                .iter_mut()
                .filter(|n| n.parent == Some(0) && matches!(n.kind, FlatNodeKind::VStack));
            if let Some(left) = cols.next() {
                left.style.flex_grow = 1.05;
            }
            let right_id = cols.next().map(|right| {
                right.style.flex_grow = 1.0;
                right.id
            });
            if let Some(rid) = right_id {
                for node in flat
                    .iter_mut()
                    .filter(|n| n.parent == Some(rid) && matches!(n.kind, FlatNodeKind::HStack))
                {
                    node.style.flex_grow = 0.0;
                }
            }
        }
        flat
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
            WidgetSize::Large4x4 => self.render_large(),
            WidgetSize::XLarge6x4 => self.render_xlarge(),
        }
    }
}

/// 建立純圖示膠囊按鈕（大尺寸可透過 `size_hint` 放大觸控高度）。
fn icon_button(action_id: &str, icon: &str, size_hint: Option<f32>) -> UiNode {
    let btn = UiNode::Button {
        action_id: action_id.to_string(),
        label: String::new(),
        icon: Some(icon.to_string()),
    };
    match size_hint {
        Some(h) => btn.with_size_hint(h),
        None => btn,
    }
}

impl PomodoroWidget {
    /// 主鍵圖示：不加樣式後綴——宿主畫成 Standard 玻璃膠囊（三態微透明白玻璃＋頂部高光，
    /// Quiet Glass §6.4）；兩側按鍵維持 `:plain` 無底色圖示鈕，共同構成主要／次要階層。
    const fn toggle_icon(&self) -> &'static str {
        if self.running { "pause" } else { "play" }
    }

    /// 階段標題（純文字、不帶前置圖示；13 / 600 主色，階段語意色只用在圓環與進度條）。
    fn title_node(&self) -> UiNode {
        UiNode::Text {
            content: self.title_text().to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 主操作（播放／暫停）居中、次要操作（重置、切換階段）分列兩側的純圖示控制列。
    ///
    /// 重置用「重新整理」環形箭頭、略過到下一階段用「三角加豎線」的跳過圖示（`next`）：
    /// 單純的右向箭頭（`chevron_right`）讀起來像「下一頁」，不像略過目前階段。
    /// 兩側次要鍵加 `:plain` 後綴（無底色圖示鈕），與媒體播放器的次要控制一致。
    fn transport_buttons(&self, size_hint: Option<f32>) -> Vec<UiNode> {
        vec![
            icon_button("reset", "refresh:plain", size_hint),
            icon_button("start_pause", self.toggle_icon(), size_hint),
            icon_button("switch_phase", "next:plain", size_hint),
        ]
    }

    /// 操作鈕各包進單欄格線：`on_render_flat` 讓播放／暫停所在格線取較大寬度成為
    /// 玻璃主鍵膠囊，兩側重置與略過為 `:plain` 無底色圖示鈕。
    fn transport_cells(&self) -> Vec<UiNode> {
        self.transport_cells_sized(None)
    }

    fn transport_cells_sized(&self, size_hint: Option<f32>) -> Vec<UiNode> {
        self.transport_buttons(size_hint)
            .into_iter()
            .map(|button| UiNode::Grid {
                columns: 1,
                gap: 0.0,
                padding: 0.0,
                children: vec![button],
            })
            .collect()
    }

    fn render_small(&self) -> UiNode {
        // 標題列右側為完成圓點（同 4x4）；時間數字以前後彈性間隔垂直置中；
        // 底部一列是與 4x2 / 4x4 相同的三顆操作鈕（重置、播放／暫停、略過），排滿整列，
        // 左右緣與標題、完成圓點對齊。每顆各包進單欄格線，`on_render_flat` 讓中間的
        // 播放／暫停取兩份寬度成為玻璃主鍵膠囊，兩側重置與略過收窄為 30 DIP 無底色圖示鈕（次要）
        UiNode::VStack {
            // 2×2 內容區僅 128 DIP 高：列距取最緊的 4 DIP 級（Quiet Glass §3.3），
            // 時間以前後彈性間隔垂直置中
            gap: 4.0,
            padding: 16.0,
            children: vec![
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        self.title_node(),
                        UiNode::Spacer,
                        self.session_dots_inline(false),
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
                    gap: SMALL_KEY_GAP,
                    padding: 0.0,
                    children: self.transport_cells(),
                },
            ],
        }
    }

    /// 4×2 圓環版：標題「專注」獨佔卡片左上的整寬標題列（與其他小工具同一基線），
    /// 其下左側圓環、右側完成圓點與操作列（整組對齊圓環垂直置中）。
    fn render_medium_ring(&self) -> UiNode {
        // 右欄每一列都靠左（尾端補彈性間隔）：圓點與按鈕列共用同一條左緣
        let leading = |mut children: Vec<UiNode>, gap: f32| {
            children.push(UiNode::Spacer);
            UiNode::HStack {
                gap,
                padding: 0.0,
                children,
            }
        };
        // 圓點組右側接「第 N/4 輪」（次要色 11 DIP），同列靠左
        let mut dots = self.session_dot_nodes();
        dots.push(self.round_caption());
        let mut info = vec![leading(dots, 8.0)];
        if let Some(next) = self.up_next_caption() {
            info.push(UiNode::caption(next, 11.0, true));
        } else if self.style == PomodoroStyle::Dashboard {
            info.push(UiNode::caption(
                format!("已完成 {} 顆番茄", self.completed_sessions),
                11.0,
                true,
            ));
        }
        // 右欄「圓點組 + 按鈕列」貼成一組（間距 12）並以前後彈性間隔垂直置中
        let group = vec![
            UiNode::Spacer,
            // 包一層橫列讓圓點組只佔內容高度，不參與剩餘空間分配
            UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![UiNode::VStack {
                    gap: 4.0,
                    padding: 0.0,
                    children: info,
                }],
            },
            // 操作列排滿右欄（右緣貼齊卡片 16 DIP 內距）：主鍵取
            // [`MEDIUM_MAIN_KEY_SHARES`] 份伸展成膠囊，兩側小圓鍵各一份
            UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: self.transport_cells(),
            },
            UiNode::Spacer,
        ];
        UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children: vec![
                self.title_node(),
                UiNode::HStack {
                    gap: 16.0,
                    padding: 0.0,
                    // 圓環包在直欄內：兩欄皆為直欄時引擎讓兩欄等高並頂端對齊，
                    // 圓環欄取得約 100 DIP 寬，圓環由列高決定大小
                    children: vec![
                        UiNode::VStack {
                            gap: 0.0,
                            padding: 0.0,
                            children: vec![UiNode::RingGauge {
                                label: String::new(),
                                ratio: self.remaining_ratio(),
                                value_text: self.format_mm_ss(),
                                color: self.phase.color(),
                            }],
                        },
                        UiNode::VStack {
                            gap: 12.0,
                            padding: 0.0,
                            children: group,
                        },
                    ],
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
        // 時間右側的操作列：彈性間隔與三格按鈕依 1 : 1 : 2 : 1 分配剩餘寬度
        hero.extend(self.transport_cells());
        UiNode::VStack {
            // 列距取 8 DIP 按鈕列級（Quiet Glass §3.3）；4×2 內容區僅 128 DIP 高，
            // 兩列保持緊湊
            gap: 8.0,
            padding: 16.0,
            children: vec![
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        self.title_node(),
                        UiNode::Spacer,
                        self.session_dots_inline(true),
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
                    ratio: self.remaining_ratio(),
                    value_text: String::new(),
                    color: self.phase.color(),
                },
            ],
        }
    }

    fn render_large(&self) -> UiNode {
        // 4×4 舒展版面：標題列採單層扁平橫列（輪次與四顆圓點緊密靠右、不被內嵌 HStack 拉散），
        // 圓環外包 8 DIP 留白並指定中央 36 DIP 大字——環寬與底軌由渲染引擎收斂進
        // 8%–10% 規範帶（Quiet Glass §7），底部為 40 DIP 觸控控制列
        let mut header = vec![self.title_node(), UiNode::Spacer, self.round_caption()];
        header.extend(self.session_dot_nodes());
        let mut controls = vec![UiNode::Spacer];
        controls.extend(self.transport_cells_sized(Some(40.0)));
        controls.push(UiNode::Spacer);
        UiNode::VStack {
            gap: 16.0,
            padding: 16.0,
            children: vec![
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: header,
                },
                UiNode::VStack {
                    // 圓環內距與其餘列同為 8 DIP，維持三列的視覺重量一致
                    gap: 0.0,
                    padding: 8.0,
                    children: vec![
                        UiNode::RingGauge {
                            label: String::new(),
                            ratio: self.remaining_ratio(),
                            value_text: self.format_mm_ss(),
                            color: self.phase.color(),
                        }
                        .with_value_font_size(36.0),
                    ],
                },
                UiNode::HStack {
                    gap: LARGE_KEY_GAP,
                    padding: 0.0,
                    children: controls,
                },
            ],
        }
    }

    /// 6×4 專屬雙欄專注版面：左側為 42 DIP 中央大字的主計時圓環（環寬與底軌由渲染引擎
    /// 收斂進 8%–10% 規範帶，Quiet Glass §7），垂直細分隔線區隔右側標題、
    /// 輪次圓點、完成累計與 42 DIP 操作控制列（主播放鍵維持約 2:1 膠囊比例）。
    ///
    /// 右欄不重複計時狀態字（Quiet Glass §8.1 資訊減法）：圓環數字與階段語意色、
    /// 加上播放／暫停鍵圖示，已在各種狀態下完整表達「計時／暫停／待命／下一階段」。
    fn render_xlarge(&self) -> UiNode {
        let mut dots_row = vec![self.round_caption()];
        dots_row.extend(self.session_dot_nodes());
        dots_row.push(UiNode::Spacer);
        let mut controls = vec![UiNode::Spacer];
        controls.extend(self.transport_cells_sized(Some(42.0)));
        controls.push(UiNode::Spacer);
        UiNode::HStack {
            gap: 20.0,
            padding: 16.0,
            children: vec![
                UiNode::VStack {
                    gap: 0.0,
                    padding: 4.0,
                    children: vec![
                        UiNode::RingGauge {
                            label: String::new(),
                            ratio: self.remaining_ratio(),
                            value_text: self.format_mm_ss(),
                            color: self.phase.color(),
                        }
                        .with_value_font_size(42.0),
                    ],
                },
                UiNode::v_divider(),
                UiNode::VStack {
                    gap: 12.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::Text {
                            content: self.title_text().to_string(),
                            size: 15.0,
                            weight: 600,
                            color: SemanticColor::Primary,
                            tabular_nums: false,
                            ellipsis: true,
                        },
                        UiNode::divider(),
                        UiNode::HStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: dots_row,
                        },
                        UiNode::caption(
                            format!("已完成 {} 顆番茄", self.completed_sessions),
                            12.0,
                            true,
                        ),
                        UiNode::Spacer,
                        UiNode::HStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: controls,
                        },
                    ],
                },
            ],
        }
    }
}

/// 2×2 操作列的鍵距 (DIP)：內容寬 128 DIP 扣兩個鍵距後均分四份，每份恰為 30 DIP 小圓鍵。
const SMALL_KEY_GAP: f32 = 4.0;

/// 完成圓點（●）尺寸 (DIP)：所有卡片尺寸統一使用同一小點尺寸（Quiet Glass §6.2 圖示克制），
/// 不再隨卡片放大縮小；滿輪後的「×N」累計標註同此尺寸。
const SESSION_DOT_DIP: f32 = 12.0;

/// 主鍵（播放／暫停）所在格線的伸展份數（兩側次要鍵各一份）。
const MAIN_KEY_SHARES: f32 = 2.0;

/// 4×2 圓環版操作列排滿右欄時主鍵的伸展份數：右欄約 182 DIP 扣兩個 8 DIP 鍵距後
/// 均分 5 份，每份約 33 DIP——次要鍵維持小圓鍵、主鍵約 100 DIP 膠囊。
const MEDIUM_MAIN_KEY_SHARES: f32 = 3.0;

/// 4×4 / 6×4 置中操作列首尾彈性間隔的伸展份數：內容寬 304 DIP 扣 4 個 12 DIP 鍵距後
/// 依 1.5 : 1 : 3 : 1 : 1.5 分配（共 8 份、每份 32 DIP）——次要鍵 32 DIP 小圓鍵、主鍵 96 DIP 膠囊。
///
/// 宿主把純圖示鈕的高度固定在 30 DIP（量測高度；上限 36 DIP、格線儲存格內不伸展），
/// 小工具端無法再加高，因此改以加寬主鍵與加大鍵距讓操作列配得上約 230 DIP 的大圓環。
const LARGE_SIDE_SPACER_SHARES: f32 = 1.5;

/// 4×4 / 6×4 主鍵（播放／暫停）所在格線的伸展份數：約 96 DIP 寬的玻璃膠囊。
const LARGE_MAIN_KEY_SHARES: f32 = 3.0;

/// 4×4 操作列的鍵距 (DIP)。
const LARGE_KEY_GAP: f32 = 12.0;

/// 6×4 右欄置中操作列首尾彈性間隔的伸展份數（主鍵 2 份、次要鍵各 1 份，主鍵約 88×42 DIP 2:1 比例）。
const XLARGE_SIDE_SPACER_SHARES: f32 = 0.35;

/// 每組（長休息前）的番茄數，與四顆完成圓點一致。
const ROUNDS_PER_SET: u32 = 4;

deskkit_sdk::export_widget!(PomodoroWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::ThemeMode;

    use super::*;

    /// 各尺寸的操作列：播放／暫停所在格取兩份寬度（主鍵），兩側次要鍵各一份。
    ///
    /// 2×2 的操作列只有三格按鈕、沒有彈性間隔（排滿整列）；4×2 圓環版也排滿右欄、
    /// 主鍵取三份伸展成膠囊；4×4 置中，主鍵取三份、首尾彈性間隔各取 1.5 份，鍵距 12 DIP。
    fn assert_controls_row(flat: &[FlatUiNode], size: WidgetSize) {
        let cell = flat.iter().find_map(|n| match &n.kind {
            deskkit_sdk::FlatNodeKind::Button { action_id, .. } if action_id == "start_pause" => {
                n.parent
            }
            _ => None,
        });
        let row = flat
            .iter()
            .find(|n| Some(n.id) == cell)
            .and_then(|n| n.parent);
        let grows: Vec<(bool, f32)> = flat
            .iter()
            .filter(|n| n.parent == row)
            .map(|n| {
                (
                    matches!(n.kind, deskkit_sdk::FlatNodeKind::Grid { columns: 1 }),
                    n.style.flex_grow,
                )
            })
            .collect();
        let expected: &[(bool, f32)] = match size {
            WidgetSize::Large4x4 => &[
                (false, LARGE_SIDE_SPACER_SHARES),
                (true, 1.0),
                (true, LARGE_MAIN_KEY_SHARES),
                (true, 1.0),
                (false, LARGE_SIDE_SPACER_SHARES),
            ],
            WidgetSize::XLarge6x4 => &[
                (false, XLARGE_SIDE_SPACER_SHARES),
                (true, 1.0),
                (true, MAIN_KEY_SHARES),
                (true, 1.0),
                (false, XLARGE_SIDE_SPACER_SHARES),
            ],
            WidgetSize::Medium4x2 => &[(true, 1.0), (true, MEDIUM_MAIN_KEY_SHARES), (true, 1.0)],
            WidgetSize::Small2x2 => &[(true, 1.0), (true, MAIN_KEY_SHARES), (true, 1.0)],
        };
        assert_eq!(grows, expected, "{size:?}");
        if size == WidgetSize::Large4x4 {
            let gap = flat.iter().find(|n| Some(n.id) == row).map(|n| n.style.gap);
            assert!(gap.is_some_and(|g| (g - LARGE_KEY_GAP).abs() < f32::EPSILON));
        }
    }

    #[test]
    fn bar_style_gives_the_main_key_two_shares() {
        let mut p = PomodoroWidget::default();
        assert!(p.on_init("display_style = bar_minimal").is_ok());
        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let flat = p.on_render_flat(&ctx);
        let main = flat.iter().find_map(|n| match &n.kind {
            deskkit_sdk::FlatNodeKind::Button { action_id, .. } if action_id == "start_pause" => {
                n.parent
            }
            _ => None,
        });
        let cell = flat.iter().find(|n| Some(n.id) == main);
        assert!(cell.is_some_and(|n| (n.style.flex_grow - MAIN_KEY_SHARES).abs() < 1e-6));
        // 其他兩顆為一份寬度的小圓鍵
        let side_cells = flat
            .iter()
            .filter(|n| {
                matches!(n.kind, deskkit_sdk::FlatNodeKind::Grid { columns: 1 })
                    && (n.style.flex_grow - 1.0).abs() < 1e-6
            })
            .count();
        assert_eq!(side_cells, 2);
    }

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

        // 4x2 圓環版：根直欄第一個子節點為整寬標題列（目前階段「長休息」），其下一列為「圓環｜圓點與操作列」
        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        assert!(matches!(
            p.on_render(&ctx),
            UiNode::VStack { children, .. } if matches!(
                children.as_slice(),
                [UiNode::Text { content, size, weight: 600, .. }, UiNode::HStack { children: row, .. }]
                    if content == "長休息"
                        && (*size - 13.0).abs() < f32::EPSILON
                        && matches!(
                        row.first(),
                        Some(UiNode::VStack { children: ring, .. })
                            if matches!(ring.as_slice(), [UiNode::RingGauge { .. }])
                    )
            )
        ));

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
            (
                WidgetSize::XLarge6x4,
                &["start_pause", "switch_phase", "reset"][..],
            ),
        ] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let flat = p.on_render_flat(&ctx);
            assert_controls_row(&flat, size);
            for id in expected {
                assert!(
                    flat.iter().any(|n| matches!(
                        &n.kind,
                        deskkit_sdk::FlatNodeKind::Button { action_id, label, icon, .. }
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

        assert_ring_follows_remaining_time();
    }

    /// 圓環比例：待命（尚未開始且停在滿時長）為 `0.0` 底軌空環（Apple Clock Timer 慣例）；
    /// 開始計時後為「剩餘時間 / 總時間」隨倒數遞減。
    /// 主鍵為玻璃膠囊（`play` / `pause`），兩側次要鍵為 `:plain` 無底色圖示。
    fn assert_ring_follows_remaining_time() {
        let ring_ratio = |p: &PomodoroWidget| -> Option<f32> {
            let large = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
            p.on_render(&large)
                .to_flat_nodes()
                .iter()
                .find_map(|n| match &n.kind {
                    deskkit_sdk::FlatNodeKind::RingGauge { ratio, .. } => Some(*ratio),
                    _ => None,
                })
        };
        let icon_of = |p: &PomodoroWidget, id: &str| -> Option<String> {
            let small = FrameContext::for_size(WidgetSize::Small2x2, ThemeMode::Dark, 1.0);
            p.on_render(&small)
                .to_flat_nodes()
                .into_iter()
                .find_map(|n| match n.kind {
                    deskkit_sdk::FlatNodeKind::Button {
                        action_id, icon, ..
                    } if action_id == id => icon,
                    _ => None,
                })
        };
        let mut p = PomodoroWidget::default();
        assert!(p.on_init("").is_ok());
        assert!(ring_ratio(&p).is_some_and(|r| r.abs() < f32::EPSILON));
        assert_eq!(icon_of(&p, "start_pause").as_deref(), Some("play"));
        assert_eq!(icon_of(&p, "reset").as_deref(), Some("refresh:plain"));
        // 略過階段用跳過圖示（三角加豎線），不用讀起來像「下一頁」的右向箭頭；次要鍵無底色
        assert_eq!(icon_of(&p, "switch_phase").as_deref(), Some("next:plain"));

        // 專注 25 分鐘剛開始為滿環（1.0），過了 5 分鐘剩 20 / 25 = 0.8
        assert!(p.on_action("start_pause"));
        assert!(ring_ratio(&p).is_some_and(|r| (r - 1.0).abs() < f32::EPSILON));
        assert_eq!(icon_of(&p, "start_pause").as_deref(), Some("pause"));
        assert!(!p.on_wakeup(0));
        assert!(p.on_wakeup(5 * 60 * 1_000));
        assert!(ring_ratio(&p).is_some_and(|r| (r - 0.8).abs() < 1e-4));

        // 短休息 5 分鐘：待命為底軌空環（0.0），開始並過了 1 分鐘剩 0.8
        assert!(p.on_wakeup(25 * 60 * 1_000));
        assert_eq!(p.phase, PomodoroPhase::ShortBreak);
        assert!(ring_ratio(&p).is_some_and(|r| r.abs() < f32::EPSILON));
        assert!(p.on_action("start_pause"));
        assert!(!p.on_wakeup(30 * 60 * 1_000));
        assert!(p.on_wakeup(31 * 60 * 1_000));
        assert!(ring_ratio(&p).is_some_and(|r| (r - 0.8).abs() < 1e-4));
    }

    const SAVED_CONFIG: &str = "phase = work\nwork_minutes = 25\ndisplay_style = ring_focus";

    use deskkit_sdk::notify_stub::{NotifyCall, pending_notification_ids, take_notify_calls};

    fn schedules(calls: &[NotifyCall]) -> Vec<(u64, String)> {
        calls
            .iter()
            .filter_map(|c| match c {
                NotifyCall::Schedule {
                    id,
                    at_ms,
                    notification,
                } => {
                    assert_eq!(id, PHASE_END_NOTIFICATION_ID);
                    assert_eq!(notification.urgency, Urgency::TimeSensitive);
                    assert_eq!(notification.on_click, ClickAction::RevealWidget);
                    assert_eq!(notification.expires_after_secs, Some(600));
                    Some((*at_ms, notification.title.clone()))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn starting_schedules_the_phase_end_and_pausing_cancels_it() {
        let _ = take_notify_calls();
        let mut p = PomodoroWidget::default();
        assert!(p.on_init(SAVED_CONFIG).is_ok());
        assert!(p.on_action("start_pause"));
        assert!(!p.on_wakeup(1_000));
        let end = 1_000 + 25 * 60 * 1_000;
        assert_eq!(
            schedules(&take_notify_calls()),
            vec![(end, "專注結束".to_string())]
        );
        // 每秒的喚醒不再重複預約
        assert!(p.on_wakeup(2_000));
        assert!(p.on_wakeup(3_000));
        assert_eq!(take_notify_calls().len(), 0);
        // 暫停：取消；繼續：以新的結束時間點重新預約
        assert!(p.on_action("start_pause"));
        assert_eq!(
            take_notify_calls(),
            vec![NotifyCall::Cancel("phase-end".into())]
        );
        assert_eq!(pending_notification_ids().len(), 0);
        assert!(p.on_action("start_pause"));
        assert!(!p.on_wakeup(10_000));
        let calls = take_notify_calls();
        assert_eq!(schedules(&calls).len(), 1);
        assert_eq!(
            schedules(&calls)[0].0,
            10_000 + u64::from(p.remaining_secs()) * 1_000
        );
        // 重置與切換階段都取消
        assert!(p.on_action("reset"));
        assert_eq!(
            take_notify_calls(),
            vec![NotifyCall::Cancel("phase-end".into())]
        );
        assert!(p.on_action("start_pause"));
        assert!(!p.on_wakeup(20_000));
        let _ = take_notify_calls();
        assert!(p.on_action("switch_phase"));
        assert_eq!(
            take_notify_calls(),
            vec![NotifyCall::Cancel("phase-end".into())]
        );
        // 管理中心改階段（計時中）也取消
        assert!(p.on_action("start_pause"));
        assert!(!p.on_wakeup(30_000));
        let _ = take_notify_calls();
        assert!(
            p.on_config_changed("phase = long_break\nwork_minutes = 25")
                .is_ok()
        );
        assert_eq!(
            take_notify_calls(),
            vec![NotifyCall::Cancel("phase-end".into())]
        );
    }

    #[test]
    fn finishing_a_phase_never_notifies_directly_and_keeps_the_host_schedule() {
        let _ = take_notify_calls();
        let mut p = PomodoroWidget::default();
        assert!(p.on_init(SAVED_CONFIG).is_ok());
        assert!(p.on_action("start_pause"));
        assert!(!p.on_wakeup(0));
        let _ = take_notify_calls();
        assert!(p.on_wakeup(25 * 60 * 1_000));
        assert_eq!(p.phase, PomodoroPhase::ShortBreak);
        // 排程是唯一來源：結束時不呼叫 notify、也不取消（宿主正在送出）
        assert_eq!(take_notify_calls().len(), 0);
        // 休息開始：預約「休息結束」
        assert!(p.on_action("start_pause"));
        assert!(!p.on_wakeup(1_600_000));
        let calls = take_notify_calls();
        assert_eq!(schedules(&calls), vec![(1_900_000, "休息結束".to_string())]);
        // 第 4 顆番茄之後是長休息
        let mut q = PomodoroWidget {
            completed_sessions: 3,
            ..PomodoroWidget::default()
        };
        let note = q.phase_end_notification();
        assert_eq!(note.title, "專注結束");
        assert_eq!(note.body, "做得好，休息 15 分鐘吧。");
        q.completed_sessions = 0;
        assert_eq!(q.phase_end_notification().body, "做得好，休息 5 分鐘吧。");
    }

    #[test]
    fn restoring_a_running_timer_reschedules_only_if_it_has_not_ended() {
        let _ = take_notify_calls();
        let saved = "v1;0;1;600;1600000;2";
        let mut p = PomodoroWidget::default();
        assert!(p.on_init(SAVED_CONFIG).is_ok());
        assert!(p.restore_state(saved));
        assert!(p.on_wakeup(1_100_000));
        assert_eq!(
            schedules(&take_notify_calls()),
            vec![(1_600_000, "專注結束".to_string())]
        );
        // 關機期間已經結束：不補預約，也不直接提醒（宿主保存的排程負責）
        let mut late = PomodoroWidget::default();
        assert!(late.on_init(SAVED_CONFIG).is_ok());
        assert!(late.restore_state(saved));
        assert!(late.on_wakeup(1_700_000));
        assert_eq!(take_notify_calls().len(), 0);
    }

    #[test]
    fn unchanged_config_does_not_reset_a_running_short_break() {
        let mut p = PomodoroWidget::default();
        assert!(p.on_init(SAVED_CONFIG).is_ok());
        assert!(p.on_action("start_pause"));
        assert!(!p.on_wakeup(0));
        // 專注結束自動進入短休息，接著開始短休息
        assert!(p.on_wakeup(25 * 60 * 1_000));
        assert_eq!(p.phase, PomodoroPhase::ShortBreak);
        assert!(p.on_action("start_pause"));
        assert!(!p.on_wakeup(1_600_000));
        assert!(p.on_wakeup(1_610_000));
        assert_eq!(p.remaining_secs(), 5 * 60 - 10);

        // 宿主推送內容不變的完整設定（背景同步、改了別的設定）：仍在短休息計時
        assert!(p.on_config_changed(SAVED_CONFIG).is_ok());
        assert_eq!(p.phase, PomodoroPhase::ShortBreak);
        assert!(p.is_running());
        assert!(p.on_wakeup(1_611_000));
        assert_eq!(p.remaining_secs(), 5 * 60 - 11);

        // 只改別的鍵：同樣不影響
        assert!(
            p.on_config_changed("phase = work\nwork_minutes = 30\ndisplay_style = dashboard")
                .is_ok()
        );
        assert!(p.is_running());
        assert_eq!(p.phase, PomodoroPhase::ShortBreak);

        // 使用者真的在管理中心改了階段：套用並停止計時
        assert!(
            p.on_config_changed("phase = long_break\nwork_minutes = 30")
                .is_ok()
        );
        assert_eq!(p.phase, PomodoroPhase::LongBreak);
        assert!(!p.is_running());
        assert_eq!(p.remaining_secs(), 15 * 60);
    }

    #[test]
    fn timer_state_survives_a_restart_through_kv() {
        let mut p = PomodoroWidget::default();
        assert!(p.on_init(SAVED_CONFIG).is_ok());
        assert!(p.on_action("switch_phase"));
        assert!(p.on_action("start_pause"));
        assert!(!p.on_wakeup(1_000_000));
        assert!(p.on_wakeup(1_060_000));
        let saved = p.persisted_state();
        assert_eq!(saved, "v1;1;1;240;1300000;0");

        // 重新啟動：設定仍是「專注」，但 KV 的計時狀態優先，從結束時間點繼續倒數
        let mut restored = PomodoroWidget::default();
        assert!(restored.on_init(SAVED_CONFIG).is_ok());
        assert!(restored.restore_state(&saved));
        assert_eq!(restored.phase, PomodoroPhase::ShortBreak);
        assert!(restored.is_running());
        assert!(restored.on_wakeup(1_200_000));
        assert_eq!(restored.remaining_secs(), 100);
        // 之後收到同樣的設定也不會被改回專注
        assert!(restored.on_config_changed(SAVED_CONFIG).is_ok());
        assert!(restored.is_running());

        // 關機期間已過結束時間點：照常進入下一階段並停止
        let mut late = PomodoroWidget::default();
        assert!(late.restore_state(&saved));
        assert!(late.on_wakeup(9_000_000));
        assert_eq!(late.phase, PomodoroPhase::Focus);
        assert!(!late.is_running());

        // 暫停中的狀態保留剩餘秒數
        assert!(restored.on_action("start_pause"));
        let paused = restored.persisted_state();
        let mut again = PomodoroWidget::default();
        assert!(again.restore_state(&paused));
        assert!(!again.is_running());
        assert_eq!(again.remaining_secs(), 100);

        // 壞資料不影響
        let mut bad = PomodoroWidget::default();
        assert!(!bad.restore_state("v1;9;1;1;1;1"));
        assert!(!bad.restore_state("garbage"));
        assert_eq!(bad.phase, PomodoroPhase::Focus);
    }

    /// 4x2 以上在圓點旁顯示「第 N/4 輪」（次要色 11 DIP，與進行中的次要色圓點同一輪）；2x2 放不下不顯示。
    #[test]
    fn round_caption_follows_the_current_dot() {
        let captions =
            |p: &PomodoroWidget, size: WidgetSize| -> Vec<(String, f32, SemanticColor)> {
                p.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                    .to_flat_nodes()
                    .into_iter()
                    .filter_map(|n| match n.kind {
                        deskkit_sdk::FlatNodeKind::Text {
                            content,
                            size,
                            color,
                            ..
                        } if content.starts_with("第 ") && content.ends_with(" 輪") => {
                            Some((content, size, color))
                        }
                        _ => None,
                    })
                    .collect()
            };
        for style in ["ring_focus", "bar_minimal", "dashboard"] {
            let mut p = PomodoroWidget::default();
            assert!(p.on_init(&format!("display_style = {style}")).is_ok());
            for (completed, expected) in [(0, "第 1/4 輪"), (2, "第 3/4 輪"), (4, "第 4/4 輪")]
            {
                p.completed_sessions = completed;
                for size in [WidgetSize::Medium4x2, WidgetSize::Large4x4] {
                    assert_eq!(
                        captions(&p, size),
                        [(expected.to_string(), 11.0, SemanticColor::Secondary)],
                        "{style} {size:?}"
                    );
                }
                assert!(captions(&p, WidgetSize::Small2x2).is_empty(), "{style}");
            }
            p.completed_sessions = 5;
            assert_eq!(p.current_round(), 2);
        }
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
        // 各尺寸皆為四顆實心圓：已完成強調色、進行中的第三輪為次要色、其餘第三色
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
                    SemanticColor::Secondary,
                    SemanticColor::Tertiary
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

        // 尚未完成任何一顆：第一輪為次要色
        p.completed_sessions = 0;
        assert_eq!(
            dots_of(&p, WidgetSize::Medium4x2),
            [
                SemanticColor::Secondary,
                SemanticColor::Tertiary,
                SemanticColor::Tertiary,
                SemanticColor::Tertiary
            ]
        );

        // 4x2：右欄的圓點組靠左（只有尾端一個彈性間隔）；按鈕列排滿右欄（沒有彈性間隔）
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
        assert_eq!(leading_rows, 1);
        let controls = flat
            .iter()
            .find(|n| {
                matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::Button { action_id, .. } if action_id == "start_pause"
                )
            })
            .and_then(|button| flat.iter().find(|cell| Some(cell.id) == button.parent))
            .and_then(|cell| cell.parent);
        assert!(
            flat.iter()
                .filter(|n| controls.is_some() && n.parent == controls)
                .all(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::Grid { columns: 1 }))
        );
    }

    fn texts(p: &PomodoroWidget, size: WidgetSize) -> Vec<String> {
        p.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                deskkit_sdk::FlatNodeKind::Text { content, .. } => Some(content),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn finished_phase_shows_an_acknowledgement_until_the_next_action() {
        let mut p = PomodoroWidget::default();
        assert!(p.on_init("").is_ok());
        assert!(p.on_action("start_pause"));
        let _ = p.on_wakeup(1_000);
        assert!(p.on_wakeup(1_000 + 25 * 60 * 1_000));
        let medium = texts(&p, WidgetSize::Medium4x2);
        assert!(medium.iter().any(|t| t == "專注完成"), "{medium:?}");
        assert!(
            medium.iter().any(|t| t == "接下來：短休息 5 分鐘"),
            "{medium:?}"
        );
        assert!(
            texts(&p, WidgetSize::Small2x2)
                .iter()
                .any(|t| t == "專注完成")
        );
        // 任何操作之後回到一般標題
        assert!(p.on_action("start_pause"));
        let medium = texts(&p, WidgetSize::Medium4x2);
        assert!(medium.iter().any(|t| t == "短休息"), "{medium:?}");
        assert!(!medium.iter().any(|t| t.starts_with("接下來")));
    }
}
