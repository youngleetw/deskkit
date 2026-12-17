//! 小工具按需微動畫狀態機（Apple 風格解析臨界阻尼彈簧物理、卡片淡入與按鈕懸停回饋）。
//!
//! 設計準則：
//! - 採用解析式二階臨界阻尼彈簧（Critically-Damped Spring），兼顧無過衝絲滑手感與任意 `dt` 數值穩定性
//! - 僅於數值變動或進場淡入期間驅動短暫高幀率重繪，收斂後立即回報 `is_animating() == false`
//! - 靜止時 0% 額外 CPU 與 0 FPS 重繪，確保嚴格滿足 `< 0.3%` 待機 CPU SLA。

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::time::{Duration, Instant};

use deskkit_common::{FlatNodeKind, FlatUiNode};

use crate::ButtonVisualState;

/// 系統是否要求減少動態（讀 [`deskkit_common::system_prefs`] 的單一快取，宿主在
/// `WM_SETTINGCHANGE` 時更新）：開啟時卡片不做位移與縮放，只保留淡入與數值過渡；管理中心的轉圈與
/// 進度動畫也據此改為靜態。
#[inline]
#[must_use]
pub fn reduce_motion() -> bool {
    deskkit_common::system_prefs::reduce_motion()
}

/// 單一數值通道之二階解析臨界阻尼彈簧狀態。
#[derive(Debug, Clone, Copy)]
struct SmoothScalar {
    current: f32,
    velocity: f32,
    target: f32,
}

impl SmoothScalar {
    const fn new(initial: f32) -> Self {
        Self {
            current: initial,
            velocity: 0.0,
            target: initial,
        }
    }

    fn set_target(&mut self, target: f32) {
        self.target = target.clamp(0.0, 1.0);
    }

    /// 以解析臨界阻尼彈簧公式推進一步（自然角頻率 `omega` 越大越俐落，保證零震盪過衝）。
    fn advance(&mut self, dt_secs: f32, omega: f32) -> bool {
        let delta = self.current - self.target;
        if delta.abs() < 0.0012 && self.velocity.abs() < 0.01 {
            self.current = self.target;
            self.velocity = 0.0;
            return false;
        }
        let dt = dt_secs.clamp(0.001, 0.05);
        let decay = (-omega * dt).exp();
        let coeff = self.velocity + omega * delta;
        self.current = self.target + (delta + coeff * dt) * decay;
        self.velocity = (self.velocity - coeff * omega * dt) * decay;

        let remaining = (self.current - self.target).abs();
        if remaining < 0.0012 && self.velocity.abs() < 0.01 {
            self.current = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}

impl SmoothScalar {
    /// 以解析欠阻尼彈簧公式推進一步（阻尼比 `zeta < 1`，帶一次輕微回彈；任意 `dt` 數值穩定）。
    fn advance_bouncy(&mut self, dt_secs: f32, omega: f32, zeta: f32) -> bool {
        let delta = self.current - self.target;
        if delta.abs() < 0.0012 && self.velocity.abs() < 0.01 {
            self.current = self.target;
            self.velocity = 0.0;
            return false;
        }
        let dt = dt_secs.clamp(0.001, 0.05);
        let damped = omega * (1.0 - zeta * zeta).max(0.01).sqrt();
        let decay = (-zeta * omega * dt).exp();
        let coeff = (self.velocity + zeta * omega * delta) / damped;
        let (sin, cos) = (damped * dt).sin_cos();
        self.current = self.target + decay * (delta * cos + coeff * sin);
        self.velocity = decay
            * ((coeff * damped - zeta * omega * delta) * cos
                - (delta * damped + zeta * omega * coeff) * sin);
        true
    }
}

/// 單顆按鈕的懸停與按壓彈簧。
#[derive(Debug, Clone, Copy)]
struct ButtonSprings {
    hover: SmoothScalar,
    press: SmoothScalar,
}

impl ButtonSprings {
    const fn idle() -> Self {
        Self {
            hover: SmoothScalar::new(0.0),
            press: SmoothScalar::new(0.0),
        }
    }

    fn is_idle(&self) -> bool {
        self.hover.current <= 0.0
            && self.hover.target <= 0.0
            && self.press.current <= 0.0
            && self.press.target <= 0.0
    }
}

/// 卡片進場起始縮放（由此彈簧放大至原尺寸，搭配淡入呈現「浮現」而非「閃現」）。
const ENTRANCE_START_SCALE: f32 = 0.94;
/// 拖移拿起時的整卡放大幅度（卡片浮起靠近使用者，放開後彈回原尺寸）。
const LIFT_SCALE_DELTA: f32 = 0.04;

/// 單一小工具視窗之微動畫控制器（平滑儀表、進度條、卡片進場、拖移拿起、Sonoma 前景淡化與按鈕懸停／按壓）。
#[derive(Debug, Clone)]
pub struct WidgetAnimator {
    ratios: HashMap<u32, SmoothScalar>,
    buttons: HashMap<String, ButtonSprings>,
    entrance: SmoothScalar,
    entrance_start: Instant,
    lift: SmoothScalar,
    sonoma_fade: SmoothScalar,
    hovered_action: Option<String>,
    pressed_action: Option<String>,
    last_tick: Instant,
    active: bool,
    /// 進行中的只有儀表彈簧（宿主可用較低的步進頻率，不必鎖定垂直同步）
    gauges_only: bool,
    /// 儀表彈簧進行中時的節點複本（跨幀重用配置；彈簧收斂後不再使用）
    scratch: Vec<FlatUiNode>,
    /// 本幀需要回填的儀表：`(節點索引, 目前比例)`
    overrides: Vec<(usize, f32)>,
    /// Smart Stack（`FP-31`）：拖移中的卡片正對準這張卡片（往下沉、變淡，表示「放開就疊上來」）
    stack_target: SmoothScalar,
    /// 拖移中的卡片顯示「放開以疊成堆疊」提示膠囊
    drop_hint: SmoothScalar,
    /// 頁碼圓點整組不透明度
    indicator_alpha: SmoothScalar,
    /// 頁碼圓點作用中膠囊的位置（成員索引 / [`INDICATOR_POSITION_SPAN`]）
    indicator_position: SmoothScalar,
    /// 換堆疊成員時的內容轉場：(開始時間, 方向：+1 下一個、-1 上一個)
    content_transition: Option<(Instant, f32, bool)>,
    /// 內容轉場目前的垂直位移 (DIP)
    content_offset: f32,
    /// 內容轉場目前的內容不透明度
    content_alpha: f32,
    /// 內容轉場正在收起上一個成員的內容（繪製時用舊節點）
    content_outgoing: bool,
    /// 使用者點了這張卡片的通知（`FP-34`）：輕輕浮起一次再落回
    attention: SmoothScalar,
}

/// 通知提示浮起時的放大量（減少動態效果時只加深投影）。
const ATTENTION_SCALE_DELTA: f32 = 0.03;
/// 通知提示浮起時的投影深度（相當於拿起的比例）。
const ATTENTION_LIFT: f32 = 0.6;
/// 通知提示的彈簧角頻率（約 0.6 秒來回）。
const ATTENTION_OMEGA: f32 = 16.0;

/// 頁碼位置正規化的分母（堆疊最多 10 個成員）。
const INDICATOR_POSITION_SPAN: f32 = 9.0;
/// 內容轉場：舊內容收起的時間。
const CONTENT_OUT: Duration = Duration::from_millis(90);
/// 內容轉場：新內容進入的時間。
const CONTENT_IN: Duration = Duration::from_millis(210);
/// 內容轉場的垂直位移 (DIP)：沿捲動方向滑動，與 iOS／macOS 堆疊相同。
const CONTENT_SHIFT_DIP: f32 = 14.0;
/// 到底回彈的時間。
const CONTENT_BOUNCE: Duration = Duration::from_millis(180);
/// 到底回彈的位移 (DIP)。
const BOUNCE_SHIFT_DIP: f32 = 4.0;

impl Default for WidgetAnimator {
    fn default() -> Self {
        Self::new_with_entrance(true)
    }
}

impl WidgetAnimator {
    /// 建立微動畫控制器；`fade_in` 為 `true` 時啟用卡片進場浮現效果。
    #[must_use]
    pub fn new_with_entrance(fade_in: bool) -> Self {
        Self::new_with_entrance_delay(fade_in, Duration::ZERO)
    }

    /// 建立微動畫控制器並延後進場起始時間（供多張卡片依序錯開浮現）。
    #[must_use]
    pub fn new_with_entrance_delay(fade_in: bool, delay: Duration) -> Self {
        let mut entrance = SmoothScalar::new(if fade_in { 0.0 } else { 1.0 });
        entrance.set_target(1.0);
        let now = Instant::now();
        Self {
            ratios: HashMap::with_capacity(8),
            buttons: HashMap::with_capacity(4),
            entrance,
            entrance_start: now + delay,
            lift: SmoothScalar::new(0.0),
            sonoma_fade: SmoothScalar::new(0.0),
            hovered_action: None,
            pressed_action: None,
            last_tick: now,
            active: fade_in,
            gauges_only: false,
            scratch: Vec::new(),
            overrides: Vec::new(),
            stack_target: SmoothScalar::new(0.0),
            drop_hint: SmoothScalar::new(0.0),
            indicator_alpha: SmoothScalar::new(0.0),
            indicator_position: SmoothScalar::new(0.0),
            content_transition: None,
            content_offset: 0.0,
            content_alpha: 1.0,
            content_outgoing: false,
            attention: SmoothScalar::new(0.0),
        }
    }

    /// 播放一次「在這裡」的提示：卡片輕輕浮起再落回（使用者點了這個小工具的通知）。
    pub fn start_attention_pulse(&mut self) {
        self.attention.set_target(1.0);
        self.wake();
    }

    /// 推進通知提示；浮到頂後自動落回。回傳是否仍在進行。
    fn advance_attention(&mut self, dt: f32) -> bool {
        if self.attention.target > 0.5 && self.attention.current > 0.9 {
            self.attention.set_target(0.0);
        }
        self.attention.advance(dt, ATTENTION_OMEGA)
    }

    /// 設定拖移中的卡片是否正對準這張卡片（放開就疊成 Smart Stack）；改變時回傳 `true`。
    pub fn set_stack_target(&mut self, targeted: bool) -> bool {
        Self::retarget(
            &mut self.stack_target,
            targeted,
            &mut self.active,
            &mut self.last_tick,
        )
    }

    /// 設定是否顯示「放開以疊成堆疊」提示膠囊；改變時回傳 `true`。
    pub fn set_drop_hint(&mut self, shown: bool) -> bool {
        Self::retarget(
            &mut self.drop_hint,
            shown,
            &mut self.active,
            &mut self.last_tick,
        )
    }

    /// 提示膠囊目前的不透明度。
    #[must_use]
    pub const fn drop_hint_alpha(&self) -> f32 {
        self.drop_hint.current
    }

    /// 設定頁碼圓點是否顯示與作用中的成員索引（換頁時膠囊以彈簧移過去）；改變時回傳 `true`。
    /// `snap` 為 `true` 時直接就位（繞回第一個時不讓膠囊掃過整排）。
    pub fn set_stack_indicator(&mut self, visible: bool, index: usize, snap: bool) -> bool {
        #[allow(clippy::cast_precision_loss)]
        let position = (index as f32 / INDICATOR_POSITION_SPAN).clamp(0.0, 1.0);
        let mut changed = Self::retarget(
            &mut self.indicator_alpha,
            visible,
            &mut self.active,
            &mut self.last_tick,
        );
        if (self.indicator_position.target - position).abs() > 0.0001 {
            if snap || self.indicator_alpha.current <= 0.001 {
                // 隱形時直接就位，下次出現不從舊位置滑過來
                self.indicator_position = SmoothScalar::new(position);
            } else {
                self.indicator_position.set_target(position);
                self.wake();
            }
            changed = true;
        }
        changed
    }

    /// 頁碼圓點目前的 (位置, 不透明度)；位置是成員索引（可為小數）。
    #[must_use]
    pub fn stack_indicator(&self) -> (f32, f32) {
        (
            self.indicator_position.current * INDICATOR_POSITION_SPAN,
            self.indicator_alpha.current,
        )
    }

    /// 開始換堆疊成員的內容轉場：舊內容沿方向滑出淡出，新內容從另一側滑入（卡片外框與陰影不動）。
    pub fn start_content_transition(&mut self, direction: i32) {
        let dir = if direction < 0 { -1.0 } else { 1.0 };
        self.content_transition = Some((Instant::now(), dir, false));
        self.content_outgoing = true;
        self.wake();
    }

    /// 堆疊已到底：內容沿方向輕推 4 DIP 再回彈（不換成員，告訴使用者「沒有下一個了」）。
    pub fn start_content_bounce(&mut self, direction: i32) {
        let dir = if direction < 0 { -1.0 } else { 1.0 };
        self.content_transition = Some((Instant::now(), dir, true));
        self.content_outgoing = false;
        self.wake();
    }

    /// 換成另一個堆疊成員：清除上一個成員的儀表彈簧與按鈕懸停／按下狀態，
    /// 新成員的儀表直接落在自己的數值，不從上一個成員的數值彈過去。
    pub fn reset_content_state(&mut self) {
        self.ratios.clear();
        self.buttons.clear();
        self.overrides.clear();
        self.scratch.clear();
        self.hovered_action = None;
        self.pressed_action = None;
    }

    /// 內容轉場目前的 (垂直位移 DIP, 內容不透明度, 是否仍在顯示舊內容)。
    #[must_use]
    pub const fn content_transition(&self) -> (f32, f32, bool) {
        (
            self.content_offset,
            self.content_alpha,
            self.content_outgoing,
        )
    }

    /// 換成員（或到底回彈）的內容轉場是否仍在進行（`FP-78`：轉場中收到的堆疊變更排隊到結束後）。
    #[must_use]
    pub const fn content_transition_active(&self) -> bool {
        self.content_transition.is_some()
    }

    fn retarget(
        scalar: &mut SmoothScalar,
        on: bool,
        active: &mut bool,
        last_tick: &mut Instant,
    ) -> bool {
        let target = if on { 1.0 } else { 0.0 };
        if (scalar.target - target).abs() < 0.001 {
            return false;
        }
        scalar.set_target(target);
        if !*active {
            *last_tick = Instant::now();
        }
        *active = true;
        true
    }

    /// 推進內容轉場；回傳是否仍在進行。
    fn advance_content_transition(&mut self, now: Instant) -> bool {
        let Some((start, dir, bounce)) = self.content_transition else {
            return false;
        };
        let reduce = reduce_motion();
        let shift = if reduce { 0.0 } else { CONTENT_SHIFT_DIP };
        let elapsed = now.saturating_duration_since(start);
        if bounce {
            let t = elapsed.as_secs_f32() / CONTENT_BOUNCE.as_secs_f32();
            if t >= 1.0 || reduce {
                self.content_transition = None;
                self.content_offset = 0.0;
                return false;
            }
            // 推出去後柔和地落回原位（結尾速度趨近 0，不像撞牆）
            self.content_offset =
                -dir * BOUNCE_SHIFT_DIP * (std::f32::consts::PI * t).sin() * (1.0 - t).sqrt();
            self.content_alpha = 1.0;
            return true;
        }
        if elapsed < CONTENT_OUT {
            let u = elapsed.as_secs_f32() / CONTENT_OUT.as_secs_f32();
            let eased = u * u;
            self.content_offset = -dir * shift * eased;
            self.content_alpha = 1.0 - eased;
            self.content_outgoing = true;
            return true;
        }
        let v = elapsed.saturating_sub(CONTENT_OUT).as_secs_f32() / CONTENT_IN.as_secs_f32();
        if v >= 1.0 {
            self.content_transition = None;
            self.content_offset = 0.0;
            self.content_alpha = 1.0;
            self.content_outgoing = false;
            return false;
        }
        let eased = 1.0 - (1.0 - v).powi(3);
        self.content_offset = dir * shift * (1.0 - eased);
        // 新內容從 15% 起淡入：舊內容淡出後不會有一瞬間的空卡
        self.content_alpha = 0.15 + 0.85 * eased;
        self.content_outgoing = false;
        true
    }

    /// 取得目前卡片整體進場透明度 (`0.0..=1.0`)。
    #[must_use]
    pub fn opacity(&self) -> f32 {
        // 被當成疊放目標時變淡，讓疊上來的卡片與落點框更清楚
        self.entrance.current * (1.0 - STACK_TARGET_FADE * self.stack_target.current)
    }

    /// 取得目前整卡縮放係數（合併進場浮現與拖移拿起回饋）。
    #[must_use]
    pub fn scale(&self) -> f32 {
        if reduce_motion() {
            return 1.0;
        }
        let entrance_scale =
            ENTRANCE_START_SCALE + (1.0 - ENTRANCE_START_SCALE) * self.entrance.current;
        entrance_scale
            * (1.0 + LIFT_SCALE_DELTA * self.lift.current)
            * (1.0 - STACK_TARGET_SINK * self.stack_target.current)
            * (1.0 + ATTENTION_SCALE_DELTA * self.attention.current.clamp(0.0, 1.0))
    }

    /// 取得目前拿起進度 (`0.0..=1.0`)，供投影加深使用。
    #[must_use]
    pub fn lift(&self) -> f32 {
        // 回彈期間彈簧會短暫越過端點；投影只取 0..=1
        self.lift
            .current
            .max(self.attention.current * ATTENTION_LIFT)
            .clamp(0.0, 1.0)
    }

    /// 取得目前 macOS Sonoma 前景淡化係數 (`0.0` = 全彩鮮明，`1.0` = 單色低干擾)。
    #[must_use]
    pub const fn sonoma_fade_factor(&self) -> f32 {
        self.sonoma_fade.current
    }

    /// 設定是否處於 Sonoma 前景淡化狀態；若目標改變則啟動平滑彈簧過渡並回傳 `true`。
    pub fn set_sonoma_faded(&mut self, faded: bool) -> bool {
        let target = if faded { 1.0 } else { 0.0 };
        if (self.sonoma_fade.target - target).abs() > 0.001 {
            self.sonoma_fade.set_target(target);
            self.wake();
            true
        } else {
            false
        }
    }

    /// 設定卡片是否正被使用者拿起拖移；狀態改變時啟動彈簧並回傳 `true`。
    pub fn set_lifted(&mut self, lifted: bool) -> bool {
        let target = if lifted { 1.0 } else { 0.0 };
        if (self.lift.target - target).abs() > 0.001 {
            self.lift.set_target(target);
            self.wake();
            true
        } else {
            false
        }
    }

    /// 立即將卡片進場動畫定格至完成狀態（用於管理中心即時同步，避免模態視窗開啟期間卡片停留在半透明狀態）。
    pub fn snap_to_full_opacity(&mut self) {
        self.entrance = SmoothScalar::new(1.0);
        self.entrance_start = Instant::now();
        self.last_tick = self.entrance_start;
    }

    /// 開始退場：進場的反向（淡出並略為縮小；「減少動態效果」時只淡出）。卡片從桌面移除前播放，
    /// [`Self::exit_finished`] 為 `true` 後即可銷毀視窗。
    pub fn start_exit(&mut self) {
        self.entrance.set_target(0.0);
        self.entrance_start = Instant::now();
        self.wake();
    }

    /// 退場淡出已完成（幾乎看不見）。
    #[must_use]
    pub fn exit_finished(&self) -> bool {
        self.entrance.target <= 0.0 && self.entrance.current <= 0.02
    }

    /// 取得目前滑鼠懸停的按鈕 `action_id`。
    #[must_use]
    pub fn hovered_action(&self) -> Option<&str> {
        self.hovered_action.as_deref()
    }

    /// 更新懸停按鈕；若狀態改變則啟動懸停彈簧並回傳 `true`。
    pub fn set_hovered_action(&mut self, action: Option<&str>) -> bool {
        if self.hovered_action.as_deref() == action {
            return false;
        }
        if let Some(prev) = self.hovered_action.take() {
            if let Some(springs) = self.buttons.get_mut(&prev) {
                springs.hover.set_target(0.0);
            }
        }
        if let Some(next) = action {
            self.buttons
                .entry(next.to_owned())
                .or_insert_with(ButtonSprings::idle)
                .hover
                .set_target(1.0);
            self.hovered_action = Some(next.to_owned());
        }
        self.wake();
        true
    }

    /// 更新按壓中的按鈕；若狀態改變則啟動按壓彈簧並回傳 `true`。
    pub fn set_pressed_action(&mut self, action: Option<&str>) -> bool {
        if self.pressed_action.as_deref() == action {
            return false;
        }
        if let Some(prev) = self.pressed_action.take() {
            if let Some(springs) = self.buttons.get_mut(&prev) {
                springs.press.set_target(0.0);
            }
        }
        if let Some(next) = action {
            self.buttons
                .entry(next.to_owned())
                .or_insert_with(ButtonSprings::idle)
                .press
                .set_target(1.0);
            self.pressed_action = Some(next.to_owned());
        }
        self.wake();
        true
    }

    /// 取得所有非靜止按鈕的互動視覺狀態（供渲染封包使用）。
    #[must_use]
    pub fn button_states(&self) -> Vec<ButtonVisualState> {
        self.buttons
            .iter()
            .filter(|(_, s)| s.hover.current > 0.001 || s.press.current > 0.001)
            .map(|(id, s)| ButtonVisualState {
                action_id: id.clone(),
                hover: s.hover.current,
                press: s.press.current,
            })
            .collect()
    }

    fn wake(&mut self) {
        if !self.active {
            // 自靜止喚醒時重設時基，避免首幀吃到長時間靜置累積的 dt
            self.last_tick = Instant::now();
        }
        self.active = true;
        self.gauges_only = false;
    }

    /// 根據最新一幀的 [`FlatUiNode`] 更新所有儀表與進度條的目標比例，並同步推進全部彈簧一步。
    ///
    /// 回傳套用目前平滑動畫數值後的節點複本供渲染器繪製。
    /// 逐幀繪製請改用零複製的 [`Self::advance`] 搭配 [`Self::animated_nodes`]。
    #[must_use]
    pub fn apply_to_nodes(&mut self, nodes: &[FlatUiNode], now: Instant) -> Vec<FlatUiNode> {
        if self.advance(nodes, now) {
            self.scratch.clone()
        } else {
            nodes.to_vec()
        }
    }

    /// [`Self::advance`] 回傳 `true` 時，套用目前儀表彈簧數值後的節點清單。
    #[must_use]
    pub fn animated_nodes(&self) -> &[FlatUiNode] {
        &self.scratch
    }

    /// 更新所有儀表與進度條的目標比例，並推進全部彈簧一步。
    ///
    /// 回傳 `true` 表示至少有一個儀表仍在移動，繪製時應改用 [`Self::animated_nodes`]；
    /// 回傳 `false` 表示 `nodes` 本身即為應繪製的內容（懸停、按壓、進場、拿起等動畫
    /// 不改變節點，完全不需要複製）。
    #[must_use]
    pub fn advance(&mut self, nodes: &[FlatUiNode], now: Instant) -> bool {
        let dt = now
            .saturating_duration_since(self.last_tick)
            .as_secs_f32()
            .clamp(0.001, 0.05);
        self.last_tick = now;

        let mut still_animating = if now >= self.entrance_start {
            self.entrance.advance(dt, ENTRANCE_OMEGA)
        } else {
            // 錯開進場：尚未輪到時維持隱形並持續要求下一幀
            self.entrance.current < 1.0
        };
        still_animating |= self.sonoma_fade.advance(dt, 14.0);
        still_animating |= self.stack_target.advance(dt, STACK_FEEDBACK_OMEGA);
        still_animating |= self.drop_hint.advance(dt, STACK_FEEDBACK_OMEGA);
        still_animating |= self.indicator_alpha.advance(dt, HOVER_OMEGA);
        still_animating |= self.indicator_position.advance(dt, STACK_FEEDBACK_OMEGA);
        still_animating |= self.advance_content_transition(now);
        still_animating |= self.lift.advance_bouncy(dt, LIFT_OMEGA, LIFT_DAMPING_RATIO);
        still_animating |= self.advance_attention(dt);

        for springs in self.buttons.values_mut() {
            still_animating |= springs.hover.advance(dt, HOVER_OMEGA);
            // 按下瞬間俐落、放開時略緩（Apple 觸控回饋的不對稱節奏）
            let press_omega = if springs.press.target > 0.5 {
                PRESS_DOWN_OMEGA
            } else {
                PRESS_UP_OMEGA
            };
            still_animating |= springs.press.advance(dt, press_omega);
        }
        self.buttons.retain(|_, s| !s.is_idle());

        // 卡片進場期間第一次出現的儀表由零掃入目標值（與淡入、放大同步完成），
        // 其餘時候（例如切換尺寸或風格）新儀表直接落在目標值，不製造多餘的動作
        let entering = self.entrance.current < 0.999;
        let entrance_live = now >= self.entrance_start;
        self.overrides.clear();
        let others_animating = still_animating;
        let mut gauge_count = 0usize;
        for (idx, node) in nodes.iter().enumerate() {
            if let FlatNodeKind::RingGauge { ratio, .. }
            | FlatNodeKind::ArcGauge { ratio, .. }
            | FlatNodeKind::ProgressBar { ratio, .. } = &node.kind
            {
                gauge_count += 1;
                // 非有限值（第三方小工具除以零）視為 0，否則彈簧永不收斂、畫面會一直鎖在垂直同步
                let target = if ratio.is_finite() {
                    ratio.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let entry = self
                    .ratios
                    .entry(node.id)
                    .or_insert_with(|| SmoothScalar::new(if entering { 0.0 } else { target }));
                // 靜止中的儀表只變動一點點（每秒的遙測抖動）或系統要求減少動態效果時直接跳到新值：
                // 閒置桌面不必為肉眼幾乎看不出的變化播放約 400 ms 的彈簧（`FP-11`）
                let small_step = (target - entry.current).abs() < GAUGE_SNAP_DELTA
                    && entry.velocity.abs() < GAUGE_REST_VELOCITY;
                entry.set_target(target);
                if !entering && (small_step || reduce_motion()) {
                    entry.current = entry.target;
                    entry.velocity = 0.0;
                }
                // 錯開進場尚未輪到這張卡片時維持在零，等卡片開始浮現才一起動
                if entrance_live && entry.advance(dt, GAUGE_OMEGA) {
                    still_animating = true;
                }
                let current = entry.current.clamp(0.0, 1.0);
                if !ratio.is_finite() || (current - *ratio).abs() > f32::EPSILON {
                    self.overrides.push((idx, current));
                }
            }
        }

        // 只有儀表仍在移動時才需要節點複本；`clone_into` 重用既有字串與陣列配置
        let overridden = !self.overrides.is_empty();
        if overridden {
            nodes.clone_into(&mut self.scratch);
            for &(idx, current) in &self.overrides {
                if let Some(
                    FlatNodeKind::RingGauge { ratio, .. }
                    | FlatNodeKind::ArcGauge { ratio, .. }
                    | FlatNodeKind::ProgressBar { ratio, .. },
                ) = self.scratch.get_mut(idx).map(|node| &mut node.kind)
                {
                    *ratio = current;
                }
            }
        }

        // 版面切換後移除已不存在節點的彈簧，避免節點 id 重用時從不相干的舊值起跳
        if self.ratios.len() > gauge_count {
            self.ratios.retain(|id, _| {
                nodes.iter().any(|node| {
                    node.id == *id
                        && matches!(
                            node.kind,
                            FlatNodeKind::RingGauge { .. }
                                | FlatNodeKind::ArcGauge { .. }
                                | FlatNodeKind::ProgressBar { .. }
                        )
                })
            });
        }

        self.active = still_animating;
        self.gauges_only = still_animating && !others_animating;
        overridden
    }

    /// 是否需要以垂直同步步進：進行中的動畫不只有儀表彈簧（懸停、按壓、進場、拿起等）。
    /// 只有儀表在移動時宿主以 [`GAUGE_STEP`] 的間隔步進即可（數值過渡，不是跟手的互動）。
    #[must_use]
    pub const fn wants_vsync(&self) -> bool {
        self.active && !self.gauges_only
    }

    /// 回傳目前是否仍有尚未收斂的微動畫（收斂後為 `false`，宿主應立即停止高頻計時器）。
    #[must_use]
    pub const fn is_animating(&self) -> bool {
        self.active
    }
}

/// 疊放目標下沉的縮小幅度。
const STACK_TARGET_SINK: f32 = 0.05;
/// 疊放目標變淡的幅度。
const STACK_TARGET_FADE: f32 = 0.25;
/// 疊放回饋與頁碼膠囊移動的彈簧角頻率（約 250ms 收斂）。
const STACK_FEEDBACK_OMEGA: f32 = 20.0;
/// 卡片進場彈簧角頻率（約 350ms 收斂）。
const ENTRANCE_OMEGA: f32 = 15.0;
/// 拖移拿起／放下彈簧角頻率。
const LIFT_OMEGA: f32 = 26.0;
/// 拿起／放下彈簧的阻尼比（略低於 1，帶一次輕微回彈，接近 Apple 的彈性手感）。
const LIFT_DAMPING_RATIO: f32 = 0.82;
/// 按鈕懸停彈簧角頻率（約 150ms 收斂）。
const HOVER_OMEGA: f32 = 34.0;
/// 按鈕按下彈簧角頻率。
const PRESS_DOWN_OMEGA: f32 = 60.0;
/// 按鈕放開彈簧角頻率。
const PRESS_UP_OMEGA: f32 = 24.0;
/// 儀表與進度條數值彈簧角頻率（約 400ms 收斂，數值變化有重量感而不拖沓）。
const GAUGE_OMEGA: f32 = 15.0;
/// 只有儀表彈簧在移動時的步進間隔（約 30 Hz；`FP-11`）。
pub const GAUGE_STEP: std::time::Duration = std::time::Duration::from_millis(33);
/// 靜止中的儀表變動小於這個比例時直接跳到新值，不播放彈簧。
const GAUGE_SNAP_DELTA: f32 = 0.02;
/// 視為靜止的儀表速度。
const GAUGE_REST_VELOCITY: f32 = 0.01;

#[cfg(test)]
mod tests {
    use deskkit_common::{AlignMode, JustifyMode, SemanticColor, StyleProps};

    use super::*;

    fn sample_ring(id: u32, ratio: f32) -> FlatUiNode {
        FlatUiNode {
            id,
            parent: None,
            kind: FlatNodeKind::RingGauge {
                label: "CPU".to_string(),
                ratio,
                value_text: "50%".to_string(),
                color: SemanticColor::Accent,
            },
            style: StyleProps {
                gap: 0.0,
                padding: 0.0,
                flex_grow: 1.0,
                align: AlignMode::Stretch,
                justify: JustifyMode::Start,
            },
            accessible_label: None,
        }
    }

    #[test]
    fn smoothly_converges_gauge_ratio_and_stops_animating() {
        let t0 = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let first = anim.apply_to_nodes(&[sample_ring(1, 0.2)], t0);
        assert!(!anim.is_animating());
        assert!(matches!(
            first[0].kind,
            FlatNodeKind::RingGauge { ratio, .. } if (ratio - 0.2).abs() < 0.001
        ));

        // 目標跳至 0.9，應啟動臨界阻尼彈簧平滑插值而非瞬間跳躍
        let mid = anim.apply_to_nodes(&[sample_ring(1, 0.9)], t0 + Duration::from_millis(32));
        assert!(anim.is_animating());
        if let FlatNodeKind::RingGauge { ratio, .. } = mid[0].kind {
            assert!(ratio > 0.22 && ratio < 0.85, "unexpected mid ratio={ratio}");
        }

        // 多步推進後必收斂且停止動畫
        let mut t = t0 + Duration::from_millis(32);
        for _ in 0..90 {
            t += Duration::from_millis(16);
            let _ = anim.apply_to_nodes(&[sample_ring(1, 0.9)], t);
        }
        assert!(!anim.is_animating());
    }

    #[test]
    fn small_changes_to_a_resting_gauge_snap_without_animating() {
        let t0 = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let _ = anim.apply_to_nodes(&[sample_ring(1, 0.40)], t0);
        assert!(!anim.is_animating());
        // 每秒的遙測抖動（1.5%）：直接跳到新值，不鎖 VSync
        let next = anim.apply_to_nodes(&[sample_ring(1, 0.415)], t0 + Duration::from_secs(1));
        assert!(!anim.is_animating());
        assert!(matches!(
            next[0].kind,
            FlatNodeKind::RingGauge { ratio, .. } if (ratio - 0.415).abs() < 0.0001
        ));
        // 明顯的變化仍然以彈簧過渡，但只有儀表在動：不需要垂直同步
        let _ = anim.apply_to_nodes(&[sample_ring(1, 0.6)], t0 + Duration::from_secs(2));
        assert!(anim.is_animating());
        assert!(!anim.wants_vsync());
        // 懸停等互動仍以垂直同步步進
        assert!(anim.set_hovered_action(Some("play")));
        assert!(anim.wants_vsync());
    }

    #[test]
    fn hover_and_settled_gauges_need_no_node_copy() {
        let t0 = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let nodes = [sample_ring(1, 0.4)];
        // 儀表已在目標值：懸停動畫進行中也不需要複製節點
        assert!(!anim.advance(&nodes, t0));
        assert!(anim.set_hovered_action(Some("play")));
        assert!(!anim.advance(&nodes, t0 + Duration::from_millis(16)));
        assert!(anim.is_animating());

        // 目標改變：改用彈簧中的複本，且複本只有比例不同
        let moved = [sample_ring(1, 0.8)];
        assert!(anim.advance(&moved, t0 + Duration::from_millis(32)));
        let animated = anim.animated_nodes();
        assert_eq!(animated.len(), 1);
        assert!(matches!(
            animated[0].kind,
            FlatNodeKind::RingGauge { ratio, .. } if ratio > 0.4 && ratio < 0.8
        ));

        // 收斂後回到零複製路徑
        let mut t = t0 + Duration::from_millis(32);
        let mut overridden = true;
        for _ in 0..120 {
            t += Duration::from_millis(16);
            overridden = anim.advance(&moved, t);
        }
        assert!(!overridden);
        assert!(!anim.is_animating());
    }

    #[test]
    fn gauges_sweep_in_from_zero_together_with_the_card_entrance() {
        let t0 = Instant::now();
        let ratio_of = |nodes: &[FlatUiNode]| match nodes[0].kind {
            FlatNodeKind::RingGauge { ratio, .. } => ratio,
            _ => f32::NAN,
        };
        // 延後 100ms 進場：輪到之前儀表停在零
        let mut anim = WidgetAnimator::new_with_entrance_delay(true, Duration::from_millis(100));
        let nodes = [sample_ring(1, 0.6)];
        assert!(anim.advance(&nodes, t0 + Duration::from_millis(16)));
        assert!(ratio_of(anim.animated_nodes()).abs() < f32::EPSILON);
        assert!(anim.is_animating());

        // 進場開始後由零掃向目標，並與卡片淡入一起收斂
        let mut t = t0 + Duration::from_millis(100);
        let mut previous = 0.0_f32;
        for _ in 0..12 {
            t += Duration::from_millis(16);
            assert!(anim.advance(&nodes, t));
            let current = ratio_of(anim.animated_nodes());
            assert!(current > previous && current < 0.6, "current={current}");
            previous = current;
        }
        for _ in 0..120 {
            t += Duration::from_millis(16);
            let _ = anim.advance(&nodes, t);
        }
        assert!(!anim.is_animating());
        assert!(!anim.advance(&nodes, t + Duration::from_millis(16)));

        // 進場結束後才出現的新儀表（切換版面）直接落在目標值
        let switched = [sample_ring(7, 0.3)];
        assert!(!anim.advance(&switched, t + Duration::from_millis(32)));
        assert!(!anim.is_animating());
    }

    #[test]
    fn non_finite_gauge_ratio_settles_at_zero_instead_of_animating_forever() {
        let t0 = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let nodes = [sample_ring(1, f32::NAN)];
        let mut t = t0;
        for _ in 0..120 {
            t += Duration::from_millis(16);
            let _ = anim.advance(&nodes, t);
        }
        assert!(!anim.is_animating());
        let settled = match anim.animated_nodes()[0].kind {
            FlatNodeKind::RingGauge { ratio, .. } => ratio,
            _ => f32::NAN,
        };
        assert!(settled.abs() < f32::EPSILON, "settled={settled}");
    }

    #[test]
    fn entrance_fades_in_to_full_opacity() {
        let mut t = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(true);
        assert!(anim.opacity() < 0.1);
        assert!(anim.scale() < 1.0);
        for _ in 0..80 {
            t += Duration::from_millis(16);
            let _ = anim.apply_to_nodes(&[], t);
        }
        assert!((anim.opacity() - 1.0).abs() < 0.001);
        assert!((anim.scale() - 1.0).abs() < 0.001);
        assert!(!anim.is_animating());
    }

    #[test]
    fn exit_fades_out_within_a_scene_switch() {
        let mut anim = WidgetAnimator::new_with_entrance(false);
        anim.start_exit();
        assert!(anim.is_animating());
        assert!(!anim.exit_finished());
        let mut t = Instant::now();
        let mut frames = 0;
        while !anim.exit_finished() && frames < 60 {
            t += Duration::from_millis(16);
            let _ = anim.apply_to_nodes(&[], t);
            frames += 1;
        }
        // 約 450 ms 內幾乎看不見（主機另有上限，到期一律銷毀）
        assert!(frames <= 28, "退場花了 {frames} 個畫格");
        assert!(anim.opacity() <= 0.02);
    }

    #[test]
    fn button_hover_and_press_springs_rise_then_settle_back_to_idle() {
        let mut t = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        assert!(anim.set_hovered_action(Some("play")));
        assert!(!anim.set_hovered_action(Some("play")));
        assert!(anim.set_pressed_action(Some("play")));
        for _ in 0..40 {
            t += Duration::from_millis(16);
            let _ = anim.apply_to_nodes(&[], t);
        }
        let states = anim.button_states();
        assert_eq!(states.len(), 1);
        assert!(states[0].hover > 0.99 && states[0].press > 0.99);
        assert!(!anim.is_animating());

        assert!(anim.set_pressed_action(None));
        assert!(anim.set_hovered_action(None));
        for _ in 0..60 {
            t += Duration::from_millis(16);
            let _ = anim.apply_to_nodes(&[], t);
        }
        assert_eq!(anim.button_states().len(), 0);
        assert!(!anim.is_animating());
    }

    #[test]
    fn lifting_card_scales_up_and_restores() {
        let mut t = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        assert!(anim.set_lifted(true));
        for _ in 0..40 {
            t += Duration::from_millis(16);
            let _ = anim.apply_to_nodes(&[], t);
        }
        assert!(anim.scale() > 1.02);
        assert!(anim.set_lifted(false));
        for _ in 0..60 {
            t += Duration::from_millis(16);
            let _ = anim.apply_to_nodes(&[], t);
        }
        assert!((anim.scale() - 1.0).abs() < 0.001);
    }

    #[test]
    fn attention_pulse_rises_once_then_settles() {
        let mut t = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        anim.start_attention_pulse();
        let mut peak_lift = 0.0f32;
        let mut animating = true;
        for _ in 0..120 {
            t += Duration::from_millis(16);
            animating = anim.advance(&[], t);
            peak_lift = peak_lift.max(anim.lift());
        }
        assert!(peak_lift > 0.5, "the card visibly lifts: {peak_lift}");
        assert!(anim.lift() < 0.01, "and settles back");
        assert!(!animating, "then stops asking for frames");
    }
}
