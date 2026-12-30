//! 小工具按需微動畫狀態機（Apple 風格解析臨界阻尼彈簧物理、卡片淡入與按鈕懸停回饋）。
//!
//! 設計準則：
//! - 採用解析式二階臨界阻尼彈簧（Critically-Damped Spring），兼顧無過衝絲滑手感與任意 `dt` 數值穩定性
//! - 僅於數值變動或進場淡入期間驅動短暫高幀率重繪，收斂後立即回報 `is_animating() == false`
//! - 靜止時 0% 額外 CPU 與 0 FPS 重繪，確保嚴格滿足 `< 0.3%` 待機 CPU SLA。

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use deskkit_common::{FlatNodeKind, FlatUiNode};

use crate::ButtonVisualState;
use crate::chart_motion::ChartMotion;
use crate::icons::{ButtonStyle, button_style};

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

    fn distance(&self) -> f32 {
        (self.target - self.current).abs()
    }

    /// 儀表用：換上新的目標並推進一步。靜止中只變動一點點（每秒的遙測抖動）或 `snap` 時直接到位，
    /// 閒置桌面不必為肉眼幾乎看不出的變化播放約 400 ms 的彈簧（`FP-11`）。
    fn follow(&mut self, target: f32, snap: bool, dt: f32) -> bool {
        self.set_target(target);
        let small = self.distance() < GAUGE_SNAP_DELTA && self.velocity.abs() < GAUGE_REST_VELOCITY;
        if snap || small {
            *self = Self::new(self.target);
            return false;
        }
        self.advance(dt, GAUGE_OMEGA)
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

/// 區間條的起點、終點與圓點。
#[derive(Debug, Clone, Copy)]
struct RangeSprings {
    start: SmoothScalar,
    end: SmoothScalar,
    marker: Option<SmoothScalar>,
}

impl RangeSprings {
    /// 非有限值（第三方小工具除以零）與排版時相同，視為 0。
    fn settled(start: f32, end: f32, marker: Option<f32>) -> Self {
        let at = |v: f32| SmoothScalar::new(finite_ratio(v));
        Self {
            start: at(start),
            end: at(end),
            marker: marker.filter(|m| m.is_finite()).map(at),
        }
    }

    /// 進場時的起點：比例條由零填滿，區間由起點展開；圓點直接在自己的位置。
    fn swept(target: Self) -> Self {
        let mut from = target;
        if target.is_bar() {
            from.start.current = 0.0;
        } else {
            from.end.current = target.start.target;
        }
        from
    }

    /// 終點為 0 是「比例條」的寫法（由 0 填到起點），與溫度區間的畫法不同。
    fn is_bar(&self) -> bool {
        self.end.target <= 0.0
    }

    fn each(&mut self) -> impl Iterator<Item = &mut SmoothScalar> {
        [&mut self.start, &mut self.end]
            .into_iter()
            .chain(self.marker.as_mut())
    }

    /// 離目標最遠的一項還差多少。
    fn distance(&self) -> f32 {
        [Some(self.start), Some(self.end), self.marker]
            .into_iter()
            .flatten()
            .map(|s| s.distance())
            .fold(0.0, f32::max)
    }
}

/// 圖示名稱代表的開關狀態；不是開關時為 `None`。
pub(crate) fn switch_state(icon: &str) -> Option<bool> {
    match icon {
        "switch_on" => Some(true),
        "switch_off" => Some(false),
        _ => None,
    }
}

/// 開關節點的動作與狀態。
fn switch_of(node: &FlatUiNode) -> Option<(&str, bool)> {
    let FlatNodeKind::Button {
        action_id, icon, ..
    } = &node.kind
    else {
        return None;
    };
    let on = switch_state(button_style(icon.as_deref()).0?)?;
    Some((action_id, on))
}

/// `0.0..=1.0` 的比例；非有限值為 0，否則彈簧永不收斂、畫面會一直重畫。
fn finite_ratio(ratio: f32) -> f32 {
    if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// 更新按鈕轉一圈的時間。
const SPIN_TURN: Duration = Duration::from_millis(1_000);
/// 更新按鈕最多轉多久：小工具沒有回報結果時也會停下來，不會一直重繪。
const SPIN_LIMIT: Duration = Duration::from_secs(30);
/// 完成後勾號停留的時間（含頭尾淡入淡出）。
const CHECK_SHOWN: Duration = Duration::from_millis(1_600);
/// 勾號淡入與淡出的時間。
const CHECK_FADE: Duration = Duration::from_millis(180);

/// 一顆更新按鈕（圖示後綴 `:busy` → `:done`）的動畫。
#[derive(Debug, Clone, Copy, PartialEq)]
enum BusyPhase {
    /// 轉動中（開始的時間）
    Spinning(Instant),
    /// 更新已結束：把這一圈轉完（開始的時間、停下的時間、是否接著顯示勾號）
    Settling(Instant, Instant, bool),
    /// 顯示勾號（開始的時間）
    Check(Instant),
    /// 轉太久而停下，等小工具更新狀態
    GaveUp,
}

impl BusyPhase {
    /// 依節點目前的樣式與時間推進；動畫結束時為 `None`。
    fn step(self, style: ButtonStyle, now: Instant) -> Option<Self> {
        let busy = style == ButtonStyle::Busy;
        match self {
            Self::Spinning(at) if busy => Some(if now.saturating_duration_since(at) < SPIN_LIMIT {
                self
            } else {
                Self::GaveUp
            }),
            Self::GaveUp if busy => Some(Self::GaveUp),
            _ if busy => Some(Self::Spinning(now)),
            Self::Spinning(at) => {
                let turns =
                    now.saturating_duration_since(at).as_secs_f32() / SPIN_TURN.as_secs_f32();
                let stop = at + SPIN_TURN.mul_f32(turns.ceil());
                Self::Settling(at, stop, style == ButtonStyle::Done).step(style, now)
            }
            Self::Settling(_, stop, _) if now < stop => Some(self),
            Self::Settling(_, _, true) => Some(Self::Check(now)),
            Self::Check(at) if now.saturating_duration_since(at) < CHECK_SHOWN => Some(self),
            Self::Settling(..) | Self::Check(_) | Self::GaveUp => None,
        }
    }

    fn spin(self, now: Instant) -> Option<f32> {
        match self {
            Self::Spinning(at) | Self::Settling(at, ..) => Some(
                (now.saturating_duration_since(at).as_secs_f32() / SPIN_TURN.as_secs_f32()).fract(),
            ),
            Self::Check(_) | Self::GaveUp => None,
        }
    }

    fn check(self, now: Instant) -> f32 {
        let Self::Check(at) = self else {
            return 0.0;
        };
        let shown = now.saturating_duration_since(at);
        let edge = shown.min(CHECK_SHOWN.saturating_sub(shown));
        // 第一幀就看得到一點，不會先空一格
        (edge.as_secs_f32() / CHECK_FADE.as_secs_f32()).clamp(0.12, 1.0)
    }
}

/// 卡片進場起始縮放（由此彈簧放大至原尺寸，搭配淡入呈現「浮現」而非「閃現」）。
const ENTRANCE_START_SCALE: f32 = 0.94;
/// 拖移拿起時的整卡放大幅度（卡片浮起靠近使用者，放開後彈回原尺寸）。
const LIFT_SCALE_DELTA: f32 = 0.04;

/// 單一小工具視窗之微動畫控制器（平滑儀表、進度條、卡片進場、拖移拿起、Sonoma 前景淡化與按鈕懸停／按壓）。
// 各個布林值是互相獨立的狀態（懸停、換片中……），不是狀態機
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone)]
pub struct WidgetAnimator {
    ratios: HashMap<u32, SmoothScalar>,
    /// 大型數值文字（百分比、溫度、速率、股價、計時等，對應 `FP-165`）的滾動彈簧：數值變動時平滑滾動
    counters: HashMap<u32, NumericSpring>,
    /// 即時走勢圖的平移（見 [`ChartMotion`]）
    charts: HashMap<u32, ChartMotion>,
    /// 區間條的起點、終點與圓點
    ranges: HashMap<u32, RangeSprings>,
    /// 開關圓鈕的位置（以 `action_id` 為鍵）
    switches: HashMap<String, SmoothScalar>,
    buttons: HashMap<String, ButtonSprings>,
    /// 更新中與剛完成的按鈕（以 `action_id` 為鍵；平時是空的）
    busy: HashMap<String, BusyPhase>,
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
    /// 本幀需要回填的區間條：`(節點索引, 目前位置)`
    range_overrides: Vec<(usize, RangeSprings)>,
    /// 本幀需要回填的滾動數值文字：`(節點索引, 格式化後的即時文字)`
    count_overrides: Vec<(usize, String)>,
    /// 本幀平移中的走勢圖：`(節點索引, 主、次線)`
    chart_overrides: Vec<(usize, [Vec<f32>; 2])>,
    /// 本幀會動的節點索引（儀表、滾動數值、走勢圖）
    moving: Vec<usize>,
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
    /// 響鈴中還要再浮起幾次，以及下一次的時間
    ring: Option<(u8, Instant)>,
    /// 內容交叉淡化已經進行的秒數（見 [`Self::start_content_fade`]）
    fade: Option<f32>,
    /// 交叉淡化中舊畫面還剩多少
    fade_left: f32,
    /// 使用者剛操作過：在這之前的大幅變動以較高的頻率步進
    user_until: Option<Instant>,
    /// 進行中的只有儀表，但其中有使用者造成的大幅變動
    brisk: bool,
    /// 正在拖的滑桿與最近一次取樣的時間：直接跟手，不經過彈簧
    held_slider: Option<(String, Instant)>,
    /// 滑鼠停在卡片上的進度（`:hover` 按鈕的不透明度）
    card_hover: f32,
    /// 滑鼠是否停在卡片上
    card_hovered: bool,
    /// 照片換片中（進度由宿主計算，這裡只負責持續要下一幀）
    photo_moving: bool,
    /// 進行中的只有換片與淡化：高更新率螢幕上每秒最多約 90 幀
    capped: bool,
}

/// 換片、淡化與使用者造成的大幅變動，兩幀的最小間隔：60 Hz 螢幕每次垂直同步（16 ms）都畫，
/// 120 Hz 以上隔一次才畫。
const VSYNC_MIN_STEP: Duration = Duration::from_millis(11);
/// 照片上的按鈕淡入與淡出的時間（秒）。
const CARD_HOVER_IN: f32 = 0.12;
const CARD_HOVER_OUT: f32 = 0.20;

/// 通知提示浮起時的放大量（減少動態效果時只加深投影）。
const ATTENTION_SCALE_DELTA: f32 = 0.03;
/// 通知提示浮起時的投影深度（相當於拿起的比例）。
const ATTENTION_LIFT: f32 = 0.6;
/// 通知提示的彈簧角頻率（約 0.6 秒來回）。
const ATTENTION_OMEGA: f32 = 16.0;
/// 響鈴中每隔這麼久再浮起一次，最多再 [`RING_REPEATS`] 次。
const RING_EVERY: Duration = Duration::from_secs(2);
const RING_REPEATS: u8 = 5;
/// 過了這麼久還沒輪到（隱藏、鎖定或被擋住）：不補播。
const RING_LATE: Duration = Duration::from_millis(500);

/// 頁碼位置正規化的分母（堆疊最多 10 個成員）。
const INDICATOR_POSITION_SPAN: f32 = 9.0;
/// 內容轉場：舊內容收起的時間。
const CONTENT_OUT: Duration = Duration::from_millis(90);
/// 內容轉場：新內容進入的時間。
const CONTENT_IN: Duration = Duration::from_millis(210);
/// 卡片內換狀態、換設定或換主題時，新舊畫面交叉淡化的時間。
const CONTENT_FADE: Duration = Duration::from_millis(180);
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
            counters: HashMap::new(),
            charts: HashMap::new(),
            ranges: HashMap::new(),
            switches: HashMap::new(),
            buttons: HashMap::with_capacity(4),
            busy: HashMap::new(),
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
            range_overrides: Vec::new(),
            count_overrides: Vec::new(),
            chart_overrides: Vec::new(),
            moving: Vec::new(),
            stack_target: SmoothScalar::new(0.0),
            drop_hint: SmoothScalar::new(0.0),
            indicator_alpha: SmoothScalar::new(0.0),
            indicator_position: SmoothScalar::new(0.0),
            content_transition: None,
            content_offset: 0.0,
            content_alpha: 1.0,
            content_outgoing: false,
            attention: SmoothScalar::new(0.0),
            ring: None,
            fade: None,
            fade_left: 0.0,
            user_until: None,
            brisk: false,
            held_slider: None,
            card_hover: 0.0,
            card_hovered: false,
            photo_moving: false,
            capped: false,
        }
    }

    /// 設定滑鼠是否停在卡片上（只有帶 `:hover` 按鈕的卡片需要）；改變時回傳 `true`。
    pub fn set_card_hovered(&mut self, hovered: bool) -> bool {
        if self.card_hovered == hovered {
            return false;
        }
        self.card_hovered = hovered;
        if reduce_motion() {
            self.card_hover = f32::from(u8::from(hovered));
        }
        self.wake();
        true
    }

    /// `:hover` 按鈕目前的不透明度。
    #[must_use]
    pub const fn card_hover(&self) -> f32 {
        self.card_hover
    }

    /// 換片進行中：在設回 `false` 之前持續要求下一幀。
    pub fn set_photo_moving(&mut self, moving: bool) {
        if moving && !self.photo_moving {
            self.wake();
        }
        self.photo_moving = moving;
    }

    /// 推進照片上按鈕的淡入淡出；回傳是否仍在進行。
    fn advance_card_hover(&mut self, dt: f32) -> bool {
        let (target, time) = if self.card_hovered {
            (1.0, CARD_HOVER_IN)
        } else {
            (0.0, CARD_HOVER_OUT)
        };
        let step = dt / time;
        self.card_hover += (target - self.card_hover).clamp(-step, step);
        (self.card_hover - target).abs() > 0.001
    }

    /// 播放一次「在這裡」的提示：卡片輕輕浮起再落回（使用者點了這個小工具的通知）。
    pub fn start_attention_pulse(&mut self) {
        self.attention.set_target(1.0);
        self.wake();
    }

    /// 開始響鈴：浮起一次，之後每 [`RING_EVERY`] 再一次，有次數上限；點卡片或停止響鈴就不再浮起。
    /// 減少動態效果時只有第一次（加深投影）。
    pub fn start_ringing(&mut self) {
        self.start_attention_pulse();
        self.ring = (!reduce_motion()).then(|| (RING_REPEATS, Instant::now() + RING_EVERY));
    }

    /// 停止響鈴：正在浮起的照常落回。
    pub fn stop_ringing(&mut self) {
        self.ring = None;
    }

    /// 到了再浮起一次的時間；錯過的（剛才看不到卡片）連同後面的都取消。
    fn advance_ring(&mut self, now: Instant) {
        let Some((left, due)) = self.ring.filter(|(_, due)| now >= *due) else {
            return;
        };
        self.ring = None;
        if now.saturating_duration_since(due) < RING_LATE && !reduce_motion() {
            self.attention.set_target(1.0);
            self.ring = (left > 1).then(|| (left - 1, due + RING_EVERY));
        }
    }

    /// 使用者剛操作了這張卡片：接下來的大幅變動用較高的頻率步進。
    pub fn note_user_change(&mut self) {
        self.user_until = Some(Instant::now() + USER_CHANGE);
    }

    /// 正在拖這支滑桿（每次取樣都呼叫）：直接跟手，不經過彈簧。
    pub fn hold_slider(&mut self, action_id: &str) {
        let now = Instant::now();
        match &mut self.held_slider {
            Some((held, at)) if held == action_id => *at = now,
            other => *other = Some((action_id.to_owned(), now)),
        }
    }

    /// 卡片內容換成另一種樣子：新舊畫面交叉淡化（減少動態效果時也保留，沒有位移）。
    /// 新的數值直接就位，不從不相干的舊值滾過來；開關照常滑動。
    /// 淡化途中再換一次時接著原本的淡化，不從頭來過。
    pub fn start_content_fade(&mut self) {
        self.settle_gauges();
        if self.fade.is_none() {
            self.fade = Some(0.0);
            self.fade_left = 1.0;
        }
        self.wake();
    }

    /// 交叉淡化中舊畫面還剩多少（`1.0` 剛開始、`0.0` 沒有在淡化）。
    #[must_use]
    pub const fn content_fade(&self) -> f32 {
        self.fade_left
    }

    /// 推進交叉淡化；回傳是否仍在進行。
    fn advance_fade(&mut self, dt: f32) -> bool {
        let Some(age) = &mut self.fade else {
            return false;
        };
        *age += dt;
        // 第一格就看得到變化，不先重畫一次舊的畫面
        let t = (*age + VSYNC_MIN_STEP.as_secs_f32()) / CONTENT_FADE.as_secs_f32();
        if t >= 1.0 {
            self.fade = None;
            self.fade_left = 0.0;
            return false;
        }
        self.fade_left = (1.0 - t).powi(2);
        true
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
        self.settle_values();
        self.buttons.clear();
        self.busy.clear();
        self.overrides.clear();
        self.range_overrides.clear();
        self.count_overrides.clear();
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
        // 新內容從 0 接續淡出的終點淡入（不跳變）；三次緩出前段上升很快，不會有一瞬間的空卡
        self.content_alpha = eased;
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
            self.stop_ringing();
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
        let mut states: Vec<ButtonVisualState> = self
            .buttons
            .iter()
            .filter(|(id, s)| {
                s.hover.current > 0.001 || s.press.current > 0.001 || self.busy.contains_key(*id)
            })
            .map(|(id, s)| ButtonVisualState {
                action_id: id.clone(),
                hover: s.hover.current,
                press: s.press.current,
                spin: None,
                check: 0.0,
                toggle: None,
            })
            .collect();
        let mut update = |id: &str, set: &dyn Fn(&mut ButtonVisualState)| {
            if let Some(state) = states.iter_mut().find(|s| s.action_id == id) {
                return set(state);
            }
            let mut state = ButtonVisualState {
                action_id: id.to_owned(),
                hover: 0.0,
                press: 0.0,
                spin: None,
                check: 0.0,
                toggle: None,
            };
            set(&mut state);
            states.push(state);
        };
        for (id, phase) in &self.busy {
            let (spin, check) = (phase.spin(self.last_tick), phase.check(self.last_tick));
            update(id, &|state| (state.spin, state.check) = (spin, check));
        }
        for (id, at) in self.switches.iter().filter(|(_, at)| at.distance() > 0.0) {
            update(id, &|state| state.toggle = Some(at.current));
        }
        states
    }

    /// 開關換了狀態時圓鈕滑過去；第一次出現或減少動態效果時直接就位。回傳是否仍在滑動。
    fn advance_switches(&mut self, nodes: &[FlatUiNode], dt: f32) -> bool {
        let mut moving = false;
        let mut seen = 0usize;
        for (idx, node) in nodes.iter().enumerate() {
            let Some((action_id, on)) = switch_of(node) else {
                continue;
            };
            // 同一個動作出現兩次時以第一個為準，否則兩邊狀態不同會一直來回
            let again = |n: &FlatUiNode| switch_of(n).is_some_and(|(id, _)| id == action_id);
            if nodes[..idx].iter().any(again) {
                continue;
            }
            seen += 1;
            let target = f32::from(u8::from(on));
            let Some(at) = self.switches.get_mut(action_id) else {
                self.switches
                    .insert(action_id.to_owned(), SmoothScalar::new(target));
                continue;
            };
            at.set_target(target);
            if reduce_motion() || !at.advance(dt, SWITCH_OMEGA) || at.distance() < 0.01 {
                *at = SmoothScalar::new(target);
            } else {
                moving = true;
            }
        }
        if self.switches.len() > seen {
            self.switches.retain(|id, _| {
                nodes
                    .iter()
                    .any(|n| switch_of(n).is_some_and(|(k, _)| k == id))
            });
        }
        moving
    }

    /// 推進更新按鈕的轉動與勾號；回傳是否仍在進行。減少動態效果時不轉動（繪製時改為變淡），
    /// 完成的勾號照常顯示。
    fn advance_busy(&mut self, nodes: &[FlatUiNode], now: Instant) -> bool {
        let mut seen = false;
        for node in nodes {
            let FlatNodeKind::Button {
                action_id, icon, ..
            } = &node.kind
            else {
                continue;
            };
            let style = button_style(icon.as_deref()).1;
            if style == ButtonStyle::Busy && !self.busy.contains_key(action_id) {
                self.busy
                    .insert(action_id.clone(), BusyPhase::Spinning(now));
            }
            let Some(phase) = self.busy.get(action_id) else {
                continue;
            };
            seen = true;
            let next = if reduce_motion() && matches!(phase, BusyPhase::Spinning(_)) {
                match style {
                    ButtonStyle::Busy => Some(BusyPhase::GaveUp),
                    ButtonStyle::Done => Some(BusyPhase::Check(now)),
                    _ => None,
                }
            } else if *phase == BusyPhase::GaveUp && style == ButtonStyle::Done {
                Some(BusyPhase::Check(now))
            } else {
                phase.step(style, now)
            };
            match next {
                Some(next) => self.busy.insert(action_id.clone(), next),
                None => self.busy.remove(action_id),
            };
        }
        if !seen {
            // 按鈕不在畫面上（換了尺寸或內容）
            self.busy.clear();
        }
        self.busy.values().any(|p| *p != BusyPhase::GaveUp)
    }

    fn wake(&mut self) {
        if !self.active {
            // 自靜止喚醒時重設時基，避免首幀吃到長時間靜置累積的 dt
            self.last_tick = Instant::now();
        }
        self.active = true;
        self.gauges_only = false;
        self.capped = false;
        self.brisk = false;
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

    /// 下一次 [`Self::advance`] 直接落在新的數值、走勢圖與開關，不從目前的畫面變過去
    /// （卡片剛才看不到）；錯過的響鈴提示也不補播。
    pub fn settle_values(&mut self) {
        self.settle_gauges();
        self.switches.clear();
        self.ring = None;
    }

    fn settle_gauges(&mut self) {
        self.ratios.clear();
        self.ranges.clear();
        self.counters.clear();
        self.charts.clear();
    }

    /// 推進一個比例（圓環、弧形、進度條、滑桿）；回傳 `(目前的值, 離目標多遠, 是否仍在移動)`。
    fn advance_ratio(
        &mut self,
        id: u32,
        ratio: f32,
        (entering, live, snap): (bool, bool, bool),
        dt: f32,
    ) -> (f32, f32, bool) {
        let target = finite_ratio(ratio);
        let entry = self
            .ratios
            .entry(id)
            .or_insert_with(|| SmoothScalar::new(if entering { 0.0 } else { target }));
        let moving = if entering && !reduce_motion() {
            // 錯開進場尚未輪到這張卡片時維持在零，等卡片開始浮現才一起動
            entry.set_target(target);
            live && entry.advance(dt, GAUGE_OMEGA)
        } else {
            entry.follow(target, snap || reduce_motion(), dt)
        };
        (entry.current.clamp(0.0, 1.0), entry.distance(), moving)
    }

    /// 推進一條區間條；與進度條相同的彈簧與規則。回傳 `(離目標多遠, 是否仍在移動)`。
    fn advance_range(
        &mut self,
        (idx, id): (usize, u32),
        (start, end, marker): (f32, f32, Option<f32>),
        (entering, live): (bool, bool),
        dt: f32,
    ) -> (f32, bool) {
        let target = RangeSprings::settled(start, end, marker);
        let entry = self.ranges.entry(id).or_insert(if entering {
            RangeSprings::swept(target)
        } else {
            target
        });
        // 換了畫法，或圓點出現、消失：沒有中間的樣子
        if entry.is_bar() != target.is_bar() || entry.marker.is_some() != target.marker.is_some() {
            *entry = target;
        }
        let goals = [Some(target.start), Some(target.end), target.marker];
        let mut moving = false;
        for (at, goal) in entry.each().zip(goals.into_iter().flatten()) {
            moving |= if entering && !reduce_motion() {
                at.set_target(goal.target);
                live && at.advance(dt, GAUGE_OMEGA)
            } else {
                at.follow(goal.target, reduce_motion(), dt)
            };
        }
        let shown = *entry;
        let distance = shown.distance();
        if distance > f32::EPSILON {
            self.range_overrides.push((idx, shown));
        }
        (distance, moving)
    }

    /// 更新所有儀表與進度條的目標比例，並推進全部彈簧一步。
    ///
    /// 回傳 `true` 表示至少有一個儀表仍在移動，繪製時應改用 [`Self::animated_nodes`]；
    /// 回傳 `false` 表示 `nodes` 本身即為應繪製的內容（懸停、按壓、進場、拿起等動畫
    /// 不改變節點，完全不需要複製）。
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn advance(&mut self, nodes: &[FlatUiNode], now: Instant) -> bool {
        let dt = now
            .saturating_duration_since(self.last_tick)
            .as_secs_f32()
            .clamp(0.001, 0.05);
        self.last_tick = now;

        let mut still_animating = if now >= self.entrance_start {
            let omega = if self.entrance.target > 0.0 {
                ENTRANCE_OMEGA
            } else {
                EXIT_OMEGA
            };
            self.entrance.advance(dt, omega)
        } else {
            // 錯開進場：尚未輪到時維持隱形並持續要求下一幀
            self.entrance.current < 1.0
        };
        still_animating |= self.sonoma_fade.advance(dt, SONOMA_OMEGA);
        still_animating |= self.stack_target.advance(dt, STACK_FEEDBACK_OMEGA);
        still_animating |= self.drop_hint.advance(dt, STACK_FEEDBACK_OMEGA);
        still_animating |= self.indicator_alpha.advance(dt, HOVER_OMEGA);
        still_animating |= self.indicator_position.advance(dt, STACK_FEEDBACK_OMEGA);
        still_animating |= self.advance_content_transition(now);
        still_animating |= self.lift.advance_bouncy(dt, LIFT_OMEGA, LIFT_DAMPING_RATIO);
        self.advance_ring(now);
        still_animating |= self.advance_attention(dt);
        still_animating |= self.advance_card_hover(dt);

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
        still_animating |= self.advance_switches(nodes, dt);

        // 卡片進場期間第一次出現的儀表由零掃入目標值（與淡入、放大同步完成），
        // 其餘時候（例如切換尺寸或風格）新儀表直接落在目標值，不製造多餘的動作
        let entering = self.entrance.current < 0.999;
        let entrance_live = now >= self.entrance_start;
        self.overrides.clear();
        self.range_overrides.clear();
        self.count_overrides.clear();
        self.chart_overrides.clear();
        let blending = self.advance_fade(dt) || self.photo_moving;
        self.capped = blending && !still_animating;
        still_animating |= blending;
        let others_animating = still_animating;
        // 轉動與勾號用儀表的步進頻率就夠順，不必鎖定垂直同步
        still_animating |= self.advance_busy(nodes, now);
        self.held_slider
            .take_if(|(_, at)| now.saturating_duration_since(*at) > SLIDER_HOLD);
        let mut farthest = 0.0_f32;
        let mut gauge_count = 0usize;
        let mut range_count = 0usize;
        let mut counter_count = 0usize;
        let mut chart_count = 0usize;
        for (idx, node) in nodes.iter().enumerate() {
            if let FlatNodeKind::Sparkline {
                primary,
                secondary,
                auto_scale,
                ..
            } = &node.kind
            {
                chart_count += 1;
                let secondary = secondary.as_deref().unwrap_or_default();
                let chart = self.charts.entry(node.id).or_default();
                let animate = entrance_live
                    && !reduce_motion()
                    && !deskkit_common::system_prefs::plain_motion();
                chart.update(*auto_scale, primary, secondary, now, animate);
                if let Some(frame) = chart.frame(now) {
                    self.chart_overrides.push((idx, frame));
                    still_animating = true;
                }
                continue;
            }
            if let FlatNodeKind::Text { content, size, .. } = &node.kind {
                if let Some(shown) = parse_hero_number(content, *size) {
                    counter_count += 1;
                    if (entrance_live || !entering)
                        && self.advance_counter(node.id, idx, &shown, dt)
                    {
                        still_animating = true;
                    }
                }
                continue;
            }
            if let FlatNodeKind::RangeBar {
                start, end, marker, ..
            } = &node.kind
            {
                range_count += 1;
                let (distance, moving) = self.advance_range(
                    (idx, node.id),
                    (*start, *end, *marker),
                    (entering, entrance_live),
                    dt,
                );
                farthest = farthest.max(distance);
                still_animating |= moving;
                continue;
            }
            if let FlatNodeKind::Slider {
                action_id, ratio, ..
            } = &node.kind
            {
                gauge_count += 1;
                let held = matches!(&self.held_slider, Some((id, _)) if id == action_id);
                let (current, distance, moving) =
                    self.advance_ratio(node.id, *ratio, (false, true, held), dt);
                farthest = farthest.max(distance);
                still_animating |= moving;
                if !ratio.is_finite() || (current - *ratio).abs() > f32::EPSILON {
                    self.overrides.push((idx, current));
                }
                continue;
            }
            if let FlatNodeKind::RingGauge { ratio, .. }
            | FlatNodeKind::ArcGauge { ratio, .. }
            | FlatNodeKind::ProgressBar { ratio, .. } = &node.kind
            {
                gauge_count += 1;
                let target = finite_ratio(*ratio);
                let (current, distance, moving) =
                    self.advance_ratio(node.id, *ratio, (entering, entrance_live, false), dt);
                farthest = farthest.max(distance);
                still_animating |= moving;
                let mut synced_gauge_pct = false;
                if !ratio.is_finite() || (current - *ratio).abs() > f32::EPSILON {
                    self.overrides.push((idx, current));
                    // 數值變動時圓環中央的百分比跟著圓環一起走（只在文字確實代表這個比例時）；
                    // 進場掃入時中央直接顯示最終數值：數字不從零數起，只有圓環本身在動
                    if let Some((shown, tail)) = (!entering)
                        .then(|| gauge_percent(&node.kind, target))
                        .flatten()
                    {
                        synced_gauge_pct = true;
                        let live = shown.at(current);
                        if live != shown {
                            let mut formatted = String::new();
                            live.write_number(&mut formatted);
                            formatted.push_str(tail);
                            self.count_overrides.push((idx, formatted));
                        }
                    }
                }
                // 圓環／弧形儀表中央非比例型數值（例如倒數計時 `25:00`、溫度 `63°C`）獨立滾動
                if !synced_gauge_pct {
                    if let FlatNodeKind::RingGauge { value_text, .. }
                    | FlatNodeKind::ArcGauge { value_text, .. } = &node.kind
                    {
                        // 若中央文字是與比例綁定的百分比，就不重複開獨立計數彈簧
                        if gauge_percent(&node.kind, target).is_none() {
                            if let Some(shown) = parse_numeric_text(value_text) {
                                counter_count += 1;
                                if (entrance_live || !entering)
                                    && self.advance_counter(node.id, idx, &shown, dt)
                                {
                                    still_animating = true;
                                }
                            }
                        }
                    }
                }
            }
        }

        let overridden = self.fill_scratch(nodes);
        self.prune_springs(nodes, gauge_count, counter_count);
        if self.charts.len() > chart_count {
            self.charts.retain(|id, _| {
                nodes
                    .iter()
                    .any(|n| n.id == *id && matches!(n.kind, FlatNodeKind::Sparkline { .. }))
            });
        }
        if self.ranges.len() > range_count {
            self.ranges.retain(|id, _| {
                nodes
                    .iter()
                    .any(|n| n.id == *id && matches!(n.kind, FlatNodeKind::RangeBar { .. }))
            });
        }
        self.active = still_animating;
        self.gauges_only = still_animating && !others_animating;
        self.user_until.take_if(|until| now >= *until);
        self.brisk = self.gauges_only && self.user_until.is_some() && farthest >= BRISK_DISTANCE;
        overridden
    }

    /// 把本幀的儀表比例與滾動中的百分比文字回填到節點複本；回傳是否需要改用複本繪製。
    fn fill_scratch(&mut self, nodes: &[FlatUiNode]) -> bool {
        // 只有儀表仍在移動時才需要節點複本；`clone_into` 重用既有字串與陣列配置
        self.moving.clear();
        self.moving
            .extend(self.overrides.iter().map(|(idx, _)| *idx));
        self.moving
            .extend(self.range_overrides.iter().map(|(idx, _)| *idx));
        self.moving
            .extend(self.count_overrides.iter().map(|(idx, _)| *idx));
        self.moving
            .extend(self.chart_overrides.iter().map(|(idx, _)| *idx));
        let overridden = !self.overrides.is_empty()
            || !self.range_overrides.is_empty()
            || !self.count_overrides.is_empty()
            || !self.chart_overrides.is_empty();
        if overridden {
            nodes.clone_into(&mut self.scratch);
            for (idx, formatted) in &self.count_overrides {
                if let Some(
                    FlatNodeKind::Text { content: text, .. }
                    | FlatNodeKind::RingGauge {
                        value_text: text, ..
                    }
                    | FlatNodeKind::ArcGauge {
                        value_text: text, ..
                    },
                ) = self.scratch.get_mut(*idx).map(|node| &mut node.kind)
                {
                    text.clone_from(formatted);
                }
            }
            for &(idx, current) in &self.overrides {
                if let Some(
                    FlatNodeKind::RingGauge { ratio, .. }
                    | FlatNodeKind::ArcGauge { ratio, .. }
                    | FlatNodeKind::ProgressBar { ratio, .. }
                    | FlatNodeKind::Slider { ratio, .. },
                ) = self.scratch.get_mut(idx).map(|node| &mut node.kind)
                {
                    *ratio = current;
                }
            }
            for &(idx, at) in &self.range_overrides {
                if let Some(FlatNodeKind::RangeBar {
                    start, end, marker, ..
                }) = self.scratch.get_mut(idx).map(|node| &mut node.kind)
                {
                    *start = at.start.current;
                    // 終點為 0 是另一種畫法：移動途中不要碰到
                    *end = if at.is_bar() {
                        0.0
                    } else {
                        at.end.current.max(0.001)
                    };
                    *marker = at.marker.map(|m| m.current);
                }
            }
            for (idx, [first, second]) in self.chart_overrides.drain(..) {
                if let Some(FlatNodeKind::Sparkline {
                    primary,
                    secondary,
                    auto_scale,
                    ..
                }) = self.scratch.get_mut(idx).map(|node| &mut node.kind)
                {
                    *primary = first;
                    if let Some(line) = secondary {
                        *line = second;
                    }
                    // 動畫中的值已經除以漸變的刻度
                    *auto_scale = false;
                }
            }
        }

        overridden
    }

    /// 版面切換後移除已不存在節點的彈簧，避免節點 id 重用時從不相干的舊值起跳。
    fn prune_springs(&mut self, nodes: &[FlatUiNode], gauge_count: usize, counter_count: usize) {
        if self.ratios.len() > gauge_count {
            self.ratios.retain(|id, _| {
                nodes.iter().any(|node| {
                    node.id == *id
                        && matches!(
                            node.kind,
                            FlatNodeKind::RingGauge { .. }
                                | FlatNodeKind::ArcGauge { .. }
                                | FlatNodeKind::ProgressBar { .. }
                                | FlatNodeKind::Slider { .. }
                        )
                })
            });
        }

        if self.counters.len() > counter_count {
            self.counters.retain(|id, _| {
                nodes.iter().any(|node| {
                    node.id == *id
                        && match &node.kind {
                            FlatNodeKind::Text { content, size, .. } => {
                                parse_hero_number(content, *size).is_some()
                            }
                            FlatNodeKind::RingGauge { value_text, .. }
                            | FlatNodeKind::ArcGauge { value_text, .. } => {
                                parse_numeric_text(value_text).is_some()
                            }
                            _ => false,
                        }
                })
            });
        }
    }

    /// 推進一個大型數值文字的滾動彈簧（支援百分比、溫度、網速、股價、倒數計時等，`FP-165`）；回傳是否仍在滾動。
    ///
    /// 第一次出現時直接落在目標值（卡片進場時數字不從零數起，與 Apple 小工具相同），
    /// 只在數值變動時滾動；單位切換或減少動態效果時一律直接顯示新值。
    fn advance_counter(&mut self, id: u32, idx: usize, shown: &ParsedNumber<'_>, dt: f32) -> bool {
        let entry = self
            .counters
            .entry(id)
            .or_insert_with(|| NumericSpring::settled(shown));
        // 單位或前後綴改變（例如 KB/s → MB/s）或系統關閉動畫：直接切換到新值，不跨單位硬滾
        let same_unit = entry.prefix == shown.prefix
            && entry.suffix == shown.suffix
            && entry.is_clock == shown.is_clock;
        if reduce_motion() || !same_unit {
            *entry = NumericSpring::settled(shown);
            return false;
        }
        let delta = (entry.to_val - shown.value).abs();
        if delta > 1e-6 {
            // 最小顯示步階死區：單一單位跳動（例如 `31% → 32%` 或番茄鐘每秒 `24:59 → 24:58`）
            // 兩值間沒有任何中間顯示字樣，直接定位而不啟動 400ms / 30Hz 彈簧重繪（遵守 FP-11 待機省電原則）；
            // 時鐘大跨度翻轉（如午夜 `23:59 → 00:00`）亦直接定位不倒轉。
            let min_step = if shown.is_clock {
                1.0
            } else {
                10_f64.powi(-i32::from(shown.decimals))
            };
            let is_settled = (entry.progress.current - entry.progress.target).abs() < 0.001
                && entry.progress.velocity.abs() < 0.01;
            let clock_wrap = shown.is_clock && delta > 600.0;
            if (is_settled && delta <= min_step + 1e-6) || clock_wrap {
                *entry = NumericSpring::settled(shown);
                return false;
            }
            let current = entry.current_value();
            entry.from_val = current;
            entry.to_val = shown.value;
            entry.progress = SmoothScalar::new(0.0);
            entry.progress.set_target(1.0);
        }
        let moving = entry.progress.advance(dt, GAUGE_OMEGA);
        if !moving {
            return false;
        }
        let live_val = entry.current_value();
        let formatted = shown.format_value(live_val);
        if formatted == shown.raw && entry.progress.current > 0.9 {
            // 顯示的數字已經到位：剩下的收斂看不出來，不再為它重畫
            *entry = NumericSpring::settled(shown);
            return false;
        }
        if formatted != shown.raw {
            self.count_overrides.push((idx, formatted));
        }
        true
    }

    /// 最近一次 [`Self::advance`] 之後會動的節點索引：繪製端據此只重畫這幾個節點。
    #[must_use]
    pub fn moving_nodes(&self) -> &[usize] {
        &self.moving
    }

    /// 這張卡片下一格的時間；靜止或鎖定垂直同步時為 `None`。
    #[must_use]
    pub fn next_step(&self) -> Option<Instant> {
        let ring = self.ring.map(|(_, due)| due).filter(|_| !self.active);
        self.gauge_step().or(ring)
    }

    fn gauge_step(&self) -> Option<Instant> {
        (self.active && self.gauges_only && !self.brisk).then(|| self.last_tick + GAUGE_STEP)
    }

    /// 現在該畫下一格：互動動畫每一幀都畫；數值與走勢圖以 [`GAUGE_STEP`] 為限，其他卡片以垂直同步
    /// 步進時也不會跟著變快。相差不到半格的一起畫，好幾張卡片很快就會對齊在同一格。
    #[must_use]
    pub fn step_due(&self, now: Instant) -> bool {
        if !self.active {
            return self.ring.is_some_and(|(_, due)| now >= due);
        }
        (!(self.capped || self.brisk) || now >= self.last_tick + VSYNC_MIN_STEP)
            && self
                .gauge_step()
                .is_none_or(|due| now + GAUGE_STEP / 2 >= due)
    }

    /// 是否需要以垂直同步步進：進行中的動畫不只有儀表彈簧（懸停、按壓、進場、拿起等）。
    /// 只有儀表在移動時宿主以 [`GAUGE_STEP`] 的間隔步進即可（數值過渡，不是跟手的互動）；
    /// 使用者剛造成的大幅變動例外（到剩下 [`BRISK_DISTANCE`] 為止）。
    #[must_use]
    pub const fn wants_vsync(&self) -> bool {
        self.active && (!self.gauges_only || self.brisk)
    }

    /// 進行中的只有儀表、數值與走勢圖：可以只重畫 [`Self::moving_nodes`]。
    #[must_use]
    pub const fn only_values_move(&self) -> bool {
        self.gauges_only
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
/// 卡片退場彈簧角頻率（約 220ms 看不見）：離開比出現快。
const EXIT_OMEGA: f32 = 26.0;
/// 桌面淡化（Sonoma）彈簧角頻率。
const SONOMA_OMEGA: f32 = 14.0;
/// 開關圓鈕滑動的彈簧角頻率（約 220ms 到位）。
const SWITCH_OMEGA: f32 = 30.0;
/// 最後一次拖曳取樣後這麼久以內，滑桿仍直接跟手（系統回報的值會晚一點到）。
const SLIDER_HOLD: Duration = Duration::from_millis(300);
/// 使用者操作後這麼久以內的大幅變動算是他造成的（切換裝置、重設計時的結果可能晚一點到）。
const USER_CHANGE: Duration = Duration::from_millis(1_500);
/// 離目標超過這個比例才算大幅變動。
const BRISK_DISTANCE: f32 = 0.15;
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
/// 會隨數值滾動的大型數值文字最小字級 (DIP)：涵蓋焦點主數字與次主數字，不動 11–14 DIP 說明文字。
const COUNTER_MIN_FONT: f32 = 16.0;

/// 通用數值文字的歸一化彈簧狀態（支援任意量級的百分比、溫度、網速、價格與 `MM:SS` 計時，`FP-165`）。
#[derive(Debug, Clone)]
struct NumericSpring {
    prefix: String,
    suffix: String,
    is_clock: bool,
    from_val: f64,
    to_val: f64,
    progress: SmoothScalar,
}

impl NumericSpring {
    fn settled(parsed: &ParsedNumber<'_>) -> Self {
        Self {
            prefix: parsed.prefix.to_string(),
            suffix: parsed.suffix.to_string(),
            is_clock: parsed.is_clock,
            from_val: parsed.value,
            to_val: parsed.value,
            progress: SmoothScalar::new(1.0),
        }
    }

    fn current_value(&self) -> f64 {
        let t = f64::from(self.progress.current.clamp(0.0, 1.0));
        self.from_val + (self.to_val - self.from_val) * t
    }
}

/// 解析後的可滾動數值文字（保留原始前後綴、小數位數、千分位逗號與 `MM:SS` 格式）。
#[derive(Debug, Clone, PartialEq)]
struct ParsedNumber<'a> {
    raw: &'a str,
    prefix: &'a str,
    suffix: &'a str,
    value: f64,
    decimals: u8,
    comma_grouped: bool,
    is_clock: bool,
    explicit_plus: bool,
    minus_char: char,
}

impl ParsedNumber<'_> {
    fn format_value(&self, val: f64) -> String {
        let mut out = String::with_capacity(self.raw.len() + 4);
        out.push_str(self.prefix);
        if self.is_clock {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let total = val.max(0.0).round() as u32;
            let _ = write!(out, "{:02}:{:02}", total / 60, total % 60);
        } else {
            let neg = val < -0.5 * 10_f64.powi(-i32::from(self.decimals));
            let abs = if neg { -val } else { val };
            if neg {
                out.push(self.minus_char);
            } else if self.explicit_plus {
                out.push('+');
            }
            let prec = usize::from(self.decimals);
            let mut num_buf = String::new();
            let _ = write!(num_buf, "{abs:.prec$}");
            if self.comma_grouped {
                let (int_part, frac_part) = num_buf
                    .split_once('.')
                    .map_or((num_buf.as_str(), None), |(i, f)| (i, Some(f)));
                for (i, ch) in int_part.bytes().enumerate() {
                    let rem = int_part.len() - i;
                    if i > 0 && rem % 3 == 0 {
                        out.push(',');
                    }
                    out.push(char::from(ch));
                }
                if let Some(frac) = frac_part {
                    out.push('.');
                    out.push_str(frac);
                }
            } else {
                out.push_str(&num_buf);
            }
        }
        out.push_str(self.suffix);
        out
    }
}

/// 解析大型數值文字（字級 ≥ [`COUNTER_MIN_FONT`]）：涵蓋百分比、氣溫、吞吐量、股價、計數與 `MM:SS` 計時；
/// 自動排除日期（`/`）、IP 位址（多個 `.`）、比例斜線（`/`）與多組數字字串。
fn parse_hero_number(content: &str, size: f32) -> Option<ParsedNumber<'_>> {
    (size >= COUNTER_MIN_FONT)
        .then(|| parse_numeric_text(content))
        .flatten()
}

/// 解析單一數值文字（供大型文字與圓環中央非比例數值共用）。
#[allow(clippy::too_many_lines)]
fn parse_numeric_text(text: &str) -> Option<ParsedNumber<'_>> {
    if text.is_empty() {
        return None;
    }
    // 略過行內圖示前綴（如 `[flame] 63°C`）
    let scan_start = if text.starts_with('[') {
        text.find(']').map_or(0, |end| end + 1)
    } else {
        0
    };
    let tail = &text[scan_start..];
    // 先辨識 `MM:SS` / `HH:MM` 形式（僅允許單一冒號、兩側各兩位數字）
    if let Some(colon_rel) = tail.find(':') {
        let colon = scan_start + colon_rel;
        if text[colon + 1..].contains(':') {
            return None;
        }
        let left = &text[scan_start..colon];
        let right = &text[colon + 1..];
        let num_start_rel = left.find(|c: char| c.is_ascii_digit())?;
        let num_start = scan_start + num_start_rel;
        let left_digits = &text[num_start..colon];
        let right_end = right
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(right.len());
        let right_digits = &right[..right_end];
        if left_digits.len() == 2
            && right_digits.len() == 2
            && left_digits.bytes().all(|b| b.is_ascii_digit())
            && right_digits.bytes().all(|b| b.is_ascii_digit())
        {
            let suffix = &right[right_end..];
            // 尾端若還有其他數字（例如 `14:25:30`）則跳過
            if suffix.bytes().any(|b| b.is_ascii_digit()) {
                return None;
            }
            let hi = left_digits.parse::<u32>().ok()?;
            let lo = right_digits.parse::<u32>().ok()?;
            if lo >= 60 {
                return None;
            }
            return Some(ParsedNumber {
                raw: text,
                prefix: &text[..num_start],
                suffix,
                value: f64::from(hi * 60 + lo),
                decimals: 0,
                comma_grouped: false,
                is_clock: true,
                explicit_plus: false,
                minus_char: '-',
            });
        }
        return None;
    }

    // 一般十進位數值（支援選配正負號、千分位逗號與至多兩位小數）
    let first_digit_rel = tail.find(|c: char| c.is_ascii_digit())?;
    let first_digit = scan_start + first_digit_rel;
    let mut num_start = first_digit;
    let mut explicit_plus = false;
    let mut negative = false;
    let mut minus_char = '-';
    if num_start > scan_start {
        let before = &text[scan_start..num_start];
        if let Some(ch) = before.chars().next_back() {
            if ch == '-' || ch == '−' {
                negative = true;
                minus_char = ch;
                num_start -= ch.len_utf8();
            } else if ch == '+' {
                explicit_plus = true;
                num_start -= 1;
            }
        }
    }
    let mut end = first_digit;
    let mut dots = 0u8;
    let mut comma_grouped = false;
    let mut decimals = 0u8;
    let bytes = text.as_bytes();
    while end < bytes.len() {
        let b = bytes[end];
        if b.is_ascii_digit() {
            if dots == 1 {
                decimals = decimals.saturating_add(1);
            }
            end += 1;
        } else if b == b'.' && dots == 0 && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
            dots += 1;
            end += 1;
        } else if b == b',' && dots == 0 && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
            comma_grouped = true;
            end += 1;
        } else {
            break;
        }
    }
    let suffix = &text[end..];
    // 排除 IP 位址（尾端又接 `.數字`）、日期／比例（尾端含第二組數字）或前綴含斜線的字串；
    // 允許單位中的斜線（如 `MB/s`、`km/h`），因單位尾端不含數字。
    if text[..num_start].contains('/')
        || suffix.starts_with('.')
        || suffix.trim() == "/"
        || suffix.bytes().any(|b| b.is_ascii_digit())
        || decimals > 2
    {
        return None;
    }
    let digits_str = &text[first_digit..end];
    let clean: String = digits_str.chars().filter(|&c| c != ',').collect();
    let mut value = clean.parse::<f64>().ok()?;
    if !value.is_finite() {
        return None;
    }
    if negative {
        value = -value;
    }
    Some(ParsedNumber {
        raw: text,
        prefix: &text[..num_start],
        suffix,
        value,
        decimals,
        comma_grouped,
        is_clock: false,
        explicit_plus,
        minus_char,
    })
}

/// 主數字或圓環中央顯示的百分比（以 0.1% 為單位保存，並記住原本有沒有小數位）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Percent {
    /// 數值 × 10（`0..=1000`）
    tenths: u32,
    /// 原文字是否帶一位小數（例如「2.8%」）
    decimal: bool,
}

impl Percent {
    /// 以相同的小數位數表示比例 `ratio`。
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn at(self, ratio: f32) -> Self {
        let ratio = ratio.clamp(0.0, 1.0);
        let tenths = if self.decimal {
            (ratio * 1000.0).round() as u32
        } else {
            (ratio * 100.0).round() as u32 * 10
        };
        Self { tenths, ..self }
    }

    /// 寫出數字部分（不含百分比號）。
    fn write_number(self, out: &mut String) {
        if self.decimal {
            let _ = write!(out, "{}.{}", self.tenths / 10, self.tenths % 10);
        } else {
            let _ = write!(out, "{}", self.tenths / 10);
        }
    }
}

/// 解析「`0%`–`100%`」形式的百分比文字（整數或一位小數，例如「13%」「2.8%」）。
fn parse_percent(text: &str) -> Option<Percent> {
    let number = text.strip_suffix('%')?;
    let (whole, frac) = number
        .split_once('.')
        .map_or((number, None), |(w, f)| (w, Some(f)));
    let digits_ok = |part: &str, max: usize| {
        !part.is_empty() && part.len() <= max && part.bytes().all(|b| b.is_ascii_digit())
    };
    if !digits_ok(whole, 3) || frac.is_some_and(|f| !digits_ok(f, 1)) {
        return None;
    }
    let whole = whole.parse::<u32>().ok()?;
    let tenth = frac.map_or(Some(0), |f| f.parse::<u32>().ok())?;
    let tenths = whole.checked_mul(10)?.checked_add(tenth)?;
    (tenths <= 1000).then_some(Percent {
        tenths,
        decimal: frac.is_some(),
    })
}

/// 圓環或弧形儀表中央文字若是百分比且與目標比例相符（誤差 1% 以內），回傳 `(數值, 含 % 之尾綴)`。
fn gauge_percent(kind: &FlatNodeKind, target: f32) -> Option<(Percent, &str)> {
    let (FlatNodeKind::RingGauge { value_text, .. } | FlatNodeKind::ArcGauge { value_text, .. }) =
        kind
    else {
        return None;
    };
    // 中央文字可帶說明（例如「71% 已使用」），只看開頭的百分比
    let pos = value_text.find('%')?;
    let head = value_text.get(..=pos)?;
    let tail = value_text.get(pos..)?;
    let shown = parse_percent(head)?;
    (shown.tenths.abs_diff(shown.at(target).tenths) <= 10).then_some((shown, tail))
}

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
                value_font_size: None,
                stroke_width: None,
            },
            style: StyleProps {
                gap: 0.0,
                padding: 0.0,
                flex_grow: 1.0,
                align: AlignMode::Stretch,
                justify: JustifyMode::Start,
                ..StyleProps::default()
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
        // 離開比出現快：約 230 ms 內幾乎看不見（主機另有上限，到期一律銷毀）
        assert!(frames <= 15, "退場花了 {frames} 個畫格");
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

    fn hero_text(id: u32, content: &str) -> FlatUiNode {
        FlatUiNode {
            kind: FlatNodeKind::Text {
                content: content.to_string(),
                size: 34.0,
                weight: 400,
                color: SemanticColor::Primary,
                tabular_nums: true,
                ellipsis: false,
            },
            ..sample_ring(id, 0.0)
        }
    }

    fn text_of(node: &FlatUiNode) -> &str {
        match &node.kind {
            FlatNodeKind::Text { content, .. } => content,
            FlatNodeKind::RingGauge { value_text, .. } => value_text,
            _ => "",
        }
    }

    #[test]
    fn hero_percent_rolls_to_the_new_value_instead_of_jumping() {
        let t0 = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let first = anim.apply_to_nodes(&[hero_text(7, "18%")], t0);
        assert_eq!(text_of(&first[0]), "18%", "第一次出現直接顯示目標值");
        assert!(!anim.is_animating());

        let mid = anim.apply_to_nodes(&[hero_text(7, "60%")], t0 + Duration::from_millis(48));
        let shown = parse_percent(text_of(&mid[0])).map_or(0, |p| p.tenths / 10);
        assert!(
            shown > 18 && shown < 60,
            "滾動中的數字應介於新舊值之間：{shown}"
        );
        assert!(anim.is_animating());

        let mut t = t0 + Duration::from_millis(48);
        let mut last = anim.apply_to_nodes(&[hero_text(7, "60%")], t);
        for _ in 0..80 {
            t += Duration::from_millis(16);
            last = anim.apply_to_nodes(&[hero_text(7, "60%")], t);
        }
        assert_eq!(text_of(&last[0]), "60%");
        assert!(!anim.is_animating());
    }

    #[test]
    fn small_or_non_numeric_text_is_never_rewritten() {
        let t0 = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let small = FlatUiNode {
            kind: FlatNodeKind::Text {
                content: "18%".to_string(),
                size: 13.0,
                weight: 400,
                color: SemanticColor::Secondary,
                tabular_nums: true,
                ellipsis: false,
            },
            ..sample_ring(1, 0.0)
        };
        let _ = anim.apply_to_nodes(
            &[
                small.clone(),
                hero_text(2, "2026/12/18"),
                hero_text(3, "192.168.1.1"),
            ],
            t0,
        );
        let mut changed = small;
        if let FlatNodeKind::Text { content, .. } = &mut changed.kind {
            *content = "90%".to_string();
        }
        let next = anim.apply_to_nodes(
            &[
                changed,
                hero_text(2, "2027/01/01"),
                hero_text(3, "10.0.0.5"),
            ],
            t0 + Duration::from_millis(32),
        );
        assert_eq!(text_of(&next[0]), "90%");
        assert_eq!(text_of(&next[1]), "2027/01/01");
        assert_eq!(text_of(&next[2]), "10.0.0.5");
    }

    #[test]
    fn universal_numeric_values_roll_smoothly_and_snap_on_unit_change() {
        let t0 = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let _ = anim.apply_to_nodes(
            &[
                hero_text(10, "20°"),
                hero_text(11, "12.4 MB/s"),
                hero_text(12, "$180.00"),
                hero_text(13, "NT$1,000"),
                hero_text(14, "10:00"),
                hero_text(15, "−5°"),
            ],
            t0,
        );
        let mid = anim.apply_to_nodes(
            &[
                hero_text(10, "30°"),
                hero_text(11, "84.0 MB/s"),
                hero_text(12, "$220.50"),
                hero_text(13, "NT$1,400"),
                hero_text(14, "05:00"),
                hero_text(15, "−12°"),
            ],
            t0 + Duration::from_millis(48),
        );
        assert!(
            text_of(&mid[0]).ends_with('°')
                && text_of(&mid[0]) != "30°"
                && text_of(&mid[0]) != "20°"
        );
        assert!(text_of(&mid[1]).ends_with(" MB/s") && text_of(&mid[1]) != "84.0 MB/s");
        assert!(text_of(&mid[2]).starts_with('$') && text_of(&mid[2]) != "$220.50");
        assert!(
            text_of(&mid[3]).starts_with("NT$1,") && text_of(&mid[3]) != "NT$1,400",
            "千分位逗號應保留：{}",
            text_of(&mid[3])
        );
        assert!(
            text_of(&mid[4]).contains(':')
                && text_of(&mid[4]) != "05:00"
                && text_of(&mid[4]) != "10:00",
            "計時數字應平滑滾動：{}",
            text_of(&mid[4])
        );
        assert!(
            text_of(&mid[5]).starts_with('−') && text_of(&mid[5]) != "−12°",
            "Unicode 減號應保留：{}",
            text_of(&mid[5])
        );

        // 單一單位跳動（如每秒倒數 24:59 → 24:58 或 31% → 32%）不啟動 30Hz 彈簧
        let mut quiet = WidgetAnimator::new_with_entrance(false);
        let _ = quiet.apply_to_nodes(&[hero_text(20, "24:59"), hero_text(21, "31%")], t0);
        let ticked = quiet.apply_to_nodes(
            &[hero_text(20, "24:58"), hero_text(21, "32%")],
            t0 + Duration::from_secs(1),
        );
        assert_eq!(text_of(&ticked[0]), "24:58");
        assert_eq!(text_of(&ticked[1]), "32%");
        assert!(!quiet.is_animating());

        // 跨午夜 23:59 → 00:00 直接定位不倒轉；reset_content_state 亦會清除舊數值記憶
        let mut midnight = WidgetAnimator::new_with_entrance(false);
        let _ = midnight.apply_to_nodes(&[hero_text(30, "23:59")], t0);
        let rolled =
            midnight.apply_to_nodes(&[hero_text(30, "00:00")], t0 + Duration::from_secs(1));
        assert_eq!(text_of(&rolled[0]), "00:00");
        assert!(!midnight.is_animating());
        anim.reset_content_state();
        let after_reset = anim.apply_to_nodes(&[hero_text(10, "5°")], t0 + Duration::from_secs(2));
        assert_eq!(text_of(&after_reset[0]), "5°");

        // 單位從 MB/s 切換成 KB/s 時直接切換，不把 84.0 當成 84.0 KB/s 往下滾
        let switched =
            anim.apply_to_nodes(&[hero_text(11, "640 KB/s")], t0 + Duration::from_millis(96));
        assert_eq!(text_of(&switched[0]), "640 KB/s");
    }

    #[test]
    fn ring_center_text_follows_the_sweeping_ring() {
        let t0 = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let ring = |ratio: f32, text: &str| FlatUiNode {
            kind: FlatNodeKind::RingGauge {
                label: "記憶體".to_string(),
                ratio,
                value_text: text.to_string(),
                color: SemanticColor::Accent,
                value_font_size: None,
                stroke_width: None,
            },
            ..sample_ring(3, ratio)
        };
        let _ = anim.apply_to_nodes(&[ring(0.2, "20%")], t0);
        let mid = anim.apply_to_nodes(&[ring(0.8, "80%")], t0 + Duration::from_millis(48));
        let shown = parse_percent(text_of(&mid[0])).map_or(0, |p| p.tenths / 10);
        assert!(
            shown > 20 && shown < 80,
            "圓環中央數字應跟著圓環移動：{shown}"
        );

        // 中央文字帶說明時只滾動數字、說明保留
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let _ = anim.apply_to_nodes(&[ring(0.2, "20% 已使用")], t0);
        let mid = anim.apply_to_nodes(&[ring(0.8, "80% 已使用")], t0 + Duration::from_millis(48));
        let text = text_of(&mid[0]);
        assert!(text.ends_with("% 已使用") && text != "80% 已使用", "{text}");

        // 中央文字不是這個比例（例如顯示容量）時保持原樣
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let _ = anim.apply_to_nodes(&[ring(0.2, "20%")], t0);
        let other = anim.apply_to_nodes(&[ring(0.8, "12%")], t0 + Duration::from_millis(48));
        assert_eq!(text_of(&other[0]), "12%");
    }

    #[test]
    fn decimal_percent_keeps_one_decimal_while_rolling() {
        let t0 = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let _ = anim.apply_to_nodes(&[hero_text(4, "2.8%")], t0);
        let mid = anim.apply_to_nodes(&[hero_text(4, "9.6%")], t0 + Duration::from_millis(48));
        let text = text_of(&mid[0]).to_string();
        let shown = parse_percent(&text);
        assert!(
            shown.is_some_and(|p| p.decimal && p.tenths > 28 && p.tenths < 96),
            "{text}"
        );
    }

    #[test]
    fn entrance_shows_final_numbers_while_only_the_ring_sweeps() {
        let t0 = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(true);
        let ring = FlatUiNode {
            kind: FlatNodeKind::RingGauge {
                label: "記憶體".to_string(),
                ratio: 0.4,
                value_text: "40%".to_string(),
                color: SemanticColor::Accent,
                value_font_size: None,
                stroke_width: None,
            },
            ..sample_ring(6, 0.4)
        };
        let first =
            anim.apply_to_nodes(&[hero_text(5, "40%"), ring], t0 + Duration::from_millis(16));
        assert_eq!(text_of(&first[0]), "40%", "進場時主數字直接顯示最終值");
        assert_eq!(text_of(&first[1]), "40%", "進場時圓環中央也直接顯示最終值");
        assert!(
            matches!(first[1].kind, FlatNodeKind::RingGauge { ratio, .. } if ratio < 0.4),
            "圓環本身仍由零掃入"
        );
    }

    #[test]
    fn parses_only_plain_percentages() {
        assert_eq!(
            parse_percent("13%"),
            Some(Percent {
                tenths: 130,
                decimal: false
            })
        );
        assert_eq!(
            parse_percent("2.8%"),
            Some(Percent {
                tenths: 28,
                decimal: true
            })
        );
        for text in ["", "%", "1.76", "101%", "2.85%", "-3%", "1,000%", "x%"] {
            assert_eq!(parse_percent(text), None, "{text}");
        }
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

    /// 每 16 ms 推進一次直到停下；回傳經過的畫格數。
    fn settle(anim: &mut WidgetAnimator, nodes: &[FlatUiNode], t: &mut Instant) -> u32 {
        for frame in 1..200 {
            *t += Duration::from_millis(16);
            let _ = anim.advance(nodes, *t);
            if !anim.is_animating() {
                return frame;
            }
        }
        unreachable!("動畫沒有停下來");
    }

    fn switch_node(on: bool) -> Vec<FlatUiNode> {
        deskkit_common::UiNode::Button {
            action_id: "wifi".to_string(),
            label: String::new(),
            icon: Some(if on { "switch_on" } else { "switch_off" }.to_string()),
        }
        .to_flat_nodes()
    }

    #[test]
    fn a_switch_slides_over_in_about_a_fifth_of_a_second_then_rests() {
        let mut t = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let _ = anim.advance(&switch_node(false), t);
        assert!(!anim.is_animating(), "第一次出現時直接在自己的位置");
        assert_eq!(anim.button_states().len(), 0);

        let mut at = 0.0;
        let mut near = 0;
        for frame in 1..40 {
            t += Duration::from_millis(16);
            let _ = anim.advance(&switch_node(true), t);
            let Some(now) = anim.button_states().first().and_then(|b| b.toggle) else {
                break;
            };
            assert!(now >= at && now < 1.0, "只往一個方向走：{at} → {now}");
            assert!(anim.wants_vsync());
            at = now;
            if now < 0.98 {
                near = frame;
            }
        }
        assert!((10..=16).contains(&near), "{near} 個畫格才到位");
        assert!(!anim.is_animating() && anim.button_states().is_empty());

        // 卡片剛才看不到：直接就位
        anim.settle_values();
        let _ = anim.advance(&switch_node(false), t + Duration::from_millis(16));
        assert!(!anim.is_animating());
        // 開關不見了：不留下它的彈簧
        let _ = anim.advance(&[], t + Duration::from_millis(32));
        assert!(anim.switches.is_empty());
    }

    fn range_node(start: f32, end: f32, marker: Option<f32>) -> Vec<FlatUiNode> {
        deskkit_common::UiNode::RangeBar {
            start,
            end,
            marker,
            start_color: SemanticColor::Accent,
            end_color: SemanticColor::Warning,
        }
        .to_flat_nodes()
    }

    fn shown_range(anim: &mut WidgetAnimator, nodes: &[FlatUiNode], t: Instant) -> [f32; 3] {
        let shown = anim.apply_to_nodes(nodes, t);
        let FlatNodeKind::RangeBar {
            start, end, marker, ..
        } = shown[0].kind
        else {
            unreachable!("不是區間條");
        };
        [start, end, marker.unwrap_or(-1.0)]
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn range_bars_follow_the_same_spring_as_progress_bars() {
        let mut t = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let before = range_node(0.2, 0.5, Some(0.3));
        assert_eq!(shown_range(&mut anim, &before, t), [0.2, 0.5, 0.3]);
        assert!(!anim.is_animating());

        let after = range_node(0.4, 0.9, Some(0.8));
        t += Duration::from_millis(32);
        let [start, end, marker] = shown_range(&mut anim, &after, t);
        assert!(start > 0.2 && start < 0.4 && end > 0.5 && end < 0.9);
        assert!(marker > 0.3 && marker < 0.8);
        assert_eq!(anim.moving_nodes(), [0]);
        assert!(anim.only_values_move() && !anim.wants_vsync());
        assert!(settle(&mut anim, &after, &mut t) < 60);
        assert_eq!(shown_range(&mut anim, &after, t), [0.4, 0.9, 0.8]);

        // 每秒的小抖動、圓點消失、換成比例條：直接到位
        for jump in [
            range_node(0.41, 0.89, Some(0.81)),
            range_node(0.41, 0.89, None),
            range_node(0.7, 0.0, None),
        ] {
            t += Duration::from_millis(32);
            let _ = anim.advance(&jump, t);
            assert!(!anim.is_animating());
        }
        // 非有限值不會讓彈簧停不下來
        t += Duration::from_millis(32);
        let _ = anim.advance(&range_node(f32::NAN, f32::INFINITY, Some(f32::NAN)), t);
        assert!(anim.ranges.values().all(|r| r.distance().is_finite()));
        let _ = anim.advance(&[], t);
        assert!(anim.ranges.is_empty());
    }

    #[test]
    fn an_entering_range_opens_from_its_start_and_a_solid_bar_fills_from_zero() {
        for (nodes, solid) in [
            (range_node(0.3, 0.8, None), false),
            (range_node(0.6, 0.0, None), true),
        ] {
            let mut anim = WidgetAnimator::new_with_entrance(true);
            let t = Instant::now() + Duration::from_millis(16);
            let [start, end, _] = shown_range(&mut anim, &nodes, t);
            if solid {
                assert!(start < 0.3 && end <= 0.0, "{start} {end}");
            } else {
                assert!((start - 0.3).abs() < 0.001 && end < 0.6, "{start} {end}");
            }
        }
    }

    fn slider_node(ratio: f32) -> Vec<FlatUiNode> {
        deskkit_common::UiNode::Slider {
            action_id: "volume".to_string(),
            label: "音量".to_string(),
            ratio,
            color: SemanticColor::Accent,
        }
        .to_flat_nodes()
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn a_slider_glides_to_outside_changes_but_sticks_to_the_finger() {
        let ratio = |anim: &mut WidgetAnimator, to: f32, t: Instant| {
            let shown = anim.apply_to_nodes(&slider_node(to), t);
            let FlatNodeKind::Slider { ratio, .. } = shown[0].kind else {
                unreachable!("不是滑桿");
            };
            ratio
        };
        let mut t = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        assert_eq!(ratio(&mut anim, 0.2, t), 0.2);
        // 拖曳中：每一次取樣都立即到位
        for to in [0.5, 0.9, 0.1] {
            t += Duration::from_millis(16);
            anim.hold_slider("volume");
            assert_eq!(ratio(&mut anim, to, t), to);
        }
        assert!(!anim.is_animating());
        // 放開一段時間後由別處改變：滑過去
        t += SLIDER_HOLD + Duration::from_millis(400);
        let mid = ratio(&mut anim, 0.8, t);
        assert!(mid > 0.1 && mid < 0.8 && anim.is_animating());
        settle(&mut anim, &slider_node(0.8), &mut t);
    }

    #[test]
    fn only_a_big_change_the_user_made_steps_every_frame() {
        let mut t = Instant::now();
        for (user, to, brisk) in [(false, 0.9, false), (true, 0.9, true), (true, 0.3, false)] {
            let mut anim = WidgetAnimator::new_with_entrance(false);
            let _ = anim.advance(&[sample_ring(1, 0.2)], t);
            if user {
                anim.note_user_change();
            }
            t += Duration::from_millis(16);
            let _ = anim.advance(&[sample_ring(1, to)], t);
            assert!(anim.is_animating());
            assert_eq!(anim.wants_vsync(), brisk, "{user} {to}");
            assert_eq!(anim.next_step().is_none(), brisk);
            assert_eq!(anim.step_due(t + Duration::from_millis(16)), brisk);
            assert!(anim.only_values_move(), "仍然只重畫圓環");
            // 剩下的一小段回到平常的步進
            for _ in 0..12 {
                t += Duration::from_millis(16);
                let _ = anim.advance(&[sample_ring(1, to)], t);
            }
            assert!(!anim.wants_vsync());
        }
    }

    #[test]
    fn a_content_fade_runs_once_and_ends_with_nothing_left() {
        let mut t = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let _ = anim.advance(&[sample_ring(1, 0.1)], t);
        anim.start_content_fade();
        let mut left = 1.0;
        let mut frames = 0;
        while anim.is_animating() {
            t += Duration::from_millis(16);
            // 新的樣子直接是新的數值
            assert!(!anim.advance(&[sample_ring(1, 0.9)], t));
            assert!(anim.content_fade() < left, "每一格都看得到進展");
            left = anim.content_fade();
            frames += 1;
            assert!(frames < 20);
        }
        assert!((9..=13).contains(&frames), "{frames} 個畫格");
        assert!(anim.content_fade() <= 0.0 && anim.next_step().is_none());
    }

    #[test]
    fn ringing_lifts_a_few_more_times_then_gives_up() {
        let mut t = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        anim.start_ringing();
        settle(&mut anim, &[], &mut t);
        let mut pulses = 0;
        while let Some(due) = anim.next_step() {
            assert!(!anim.step_due(t), "中間不醒來");
            t = due;
            assert!(anim.step_due(t));
            let _ = anim.advance(&[], t);
            assert!(anim.is_animating());
            settle(&mut anim, &[], &mut t);
            pulses += 1;
            assert!(pulses < 20);
        }
        assert_eq!(pulses, RING_REPEATS);

        // 停止、點卡片、剛才看不到、錯過時間：都不再浮起
        for how in 0..4 {
            let mut anim = WidgetAnimator::new_with_entrance(false);
            let mut t = Instant::now();
            anim.start_ringing();
            settle(&mut anim, &[], &mut t);
            match how {
                0 => anim.stop_ringing(),
                1 => {
                    let _ = anim.set_pressed_action(Some("stop"));
                    let _ = anim.set_pressed_action(None);
                    settle(&mut anim, &[], &mut t);
                }
                2 => anim.settle_values(),
                _ => {
                    let _ = anim.advance(&[], t + Duration::from_secs(30));
                }
            }
            assert!(!anim.is_animating() && anim.next_step().is_none(), "{how}");
        }
    }

    fn refresh_node(style: &str) -> Vec<FlatUiNode> {
        deskkit_common::UiNode::Button {
            action_id: "refresh".to_string(),
            label: String::new(),
            icon: Some(format!("refresh:{style}")),
        }
        .to_flat_nodes()
    }

    #[test]
    fn a_refresh_button_turns_finishes_the_turn_and_shows_a_check() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let _ = anim.advance(&refresh_node("quiet"), at(0));
        assert!(!anim.is_animating() && anim.button_states().is_empty());
        let _ = anim.advance(&refresh_node("busy"), at(10));
        let _ = anim.advance(&refresh_node("busy"), at(260));
        assert!(anim.is_animating() && !anim.wants_vsync());
        let spin = anim.button_states()[0].spin.expect("spinning");
        assert!((spin - 0.25).abs() < 0.01, "{spin}");
        // 結果提早到：把這一圈轉完才換成勾號
        let _ = anim.advance(&refresh_node("done"), at(500));
        assert!(anim.button_states()[0].spin.is_some());
        let _ = anim.advance(&refresh_node("done"), at(1_020));
        let _ = anim.advance(&refresh_node("done"), at(1_500));
        let state = anim.button_states();
        assert!(state[0].spin.is_none() && state[0].check > 0.99);
        // 勾號收起後停止重繪，就算小工具還寫著 done
        let _ = anim.advance(&refresh_node("done"), at(3_000));
        assert!(!anim.is_animating() && anim.button_states().is_empty());
        let _ = anim.advance(&refresh_node("done"), at(3_100));
        assert!(!anim.is_animating());
    }

    #[test]
    fn a_refresh_that_never_ends_stops_turning() {
        let start = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(false);
        let busy = refresh_node("busy");
        let _ = anim.advance(&busy, start);
        let _ = anim.advance(&busy, start + SPIN_LIMIT + Duration::from_millis(1));
        assert!(!anim.is_animating());
        assert_eq!(anim.button_states()[0].spin, None);
        // 失敗：不顯示勾號
        let _ = anim.advance(&refresh_node("quiet"), start + SPIN_LIMIT * 2);
        assert!(anim.button_states().is_empty() && !anim.is_animating());
    }
}
