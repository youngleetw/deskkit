//! 小工具庫卡片的 2.5D 傾斜（`T2.3`）：滑鼠移到卡片上時，卡片朝游標方向微微傾斜並浮起。
//!
//! - [`CardTiltDeck`] 只管動態：游標位置換成目標姿態，以解析臨界阻尼彈簧收斂；最後一次輸入後
//!   [`SETTLE_LIMIT`] 內必定靜止，宿主即可停用計時器。
//! - [`TiltRenderer`] 只管繪製：把已快取的縮圖位圖以 `CLSID_D2D13DPerspectiveTransform` 畫成目前姿態；
//!   姿態為平放時就是一般的 `DrawBitmap`，完全不經過效果。
//! - 「減少動態效果」與高對比：不旋轉也不縮放，改以靜態外框標示滑過的卡片，立即出現、立即消失。
//! - 只有滑鼠會傾斜卡片，鍵盤焦點沒有對應的入口；命中測試一律使用平放的卡片範圍。
//! - 檔尾的 [`ShelfTilt`] 把兩者接到小工具庫的展示架：以套件、模式與尺寸辨識卡片，縮圖每秒更新或
//!   清單重新整理都不會讓傾斜重新開始。
//! - 卡片材質維持緞面霧面：沒有高光，也沒有隨游標移動的光澤。

#![allow(unsafe_code)]

use std::time::{Duration, Instant};

use deskkit_common::widget_look::WidgetLook;
use deskkit_common::{CARD_CORNER_RADIUS_DIP, ColorRgba, ThemeMode, WidgetSize};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_COLOR_F, D2D1_COMPOSITE_MODE_DESTINATION_OUT, D2D1_COMPOSITE_MODE_SOURCE_OVER,
};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1Composite, CLSID_D2D1Scale, CLSID_D2D1Shadow, CLSID_D2D12DAffineTransform,
    CLSID_D2D13DPerspectiveTransform, D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX,
    D2D1_3DPERSPECTIVETRANSFORM_INTERPOLATION_MODE_CUBIC, D2D1_3DPERSPECTIVETRANSFORM_PROP_DEPTH,
    D2D1_3DPERSPECTIVETRANSFORM_PROP_GLOBAL_OFFSET,
    D2D1_3DPERSPECTIVETRANSFORM_PROP_INTERPOLATION_MODE,
    D2D1_3DPERSPECTIVETRANSFORM_PROP_PERSPECTIVE_ORIGIN, D2D1_3DPERSPECTIVETRANSFORM_PROP_ROTATION,
    D2D1_3DPERSPECTIVETRANSFORM_PROP_ROTATION_ORIGIN, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_COMPOSITE_PROP_MODE, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1, D2D1_PROPERTY_TYPE_UNKNOWN,
    D2D1_ROUNDED_RECT, D2D1_SCALE_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
    D2D1_SCALE_PROP_INTERPOLATION_MODE, D2D1_SCALE_PROP_SCALE,
    D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION, D2D1_SHADOW_PROP_COLOR, ID2D1Bitmap1, ID2D1Device,
    ID2D1DeviceContext, ID2D1Effect,
};
use windows::core::{GUID, Interface};
use windows_numerics::Matrix3x2;

use super::gallery::THUMB_OUTSET_DIP;
use super::{HitId, MANAGER_TAB_GALLERY, ManagerUiState, stroke_inset_rounded};
use crate::RenderError;
use crate::animator::reduce_motion;
use crate::device::classify_dx_error;

/// 游標在上下緣時繞水平軸的旋轉角（度）。
pub const MAX_ROTATE_X_DEG: f32 = 5.5;
/// 游標在左右緣時繞垂直軸的旋轉角（度）。
pub const MAX_ROTATE_Y_DEG: f32 = 6.5;
/// 浮起時的放大量。
pub const LIFT_SCALE_DELTA: f32 = 0.022;
/// 投影隨游標反向移動的最大距離（DIP）。
pub const SHADOW_SHIFT_DIP: f32 = 6.0;
/// 浮起時投影往下的固定位移（DIP）。
pub const SHADOW_DROP_DIP: f32 = 8.0;
/// 最後一次輸入後，動畫最晚在這個時間靜止（含最後一格在內不超過 400 ms）。
pub const SETTLE_LIMIT: Duration = Duration::from_millis(360);
/// 同時有姿態的卡片上限：目前滑過的一張，加上正在放平的幾張。
pub const MAX_ACTIVE_CARDS: usize = 4;
/// 減少動態效果與高對比時，靜態外框的線寬（DIP）。
pub const EMPHASIS_WIDTH_DIP: f32 = 2.0;

/// 傾斜彈簧的角頻率：約 0.2 秒到達 95%，[`SETTLE_LIMIT`] 時殘差低於 0.03 度。
const TILT_OMEGA: f32 = 24.0;
/// 正規化數值與目標的差小於這個值，且速度夠慢時視為到位。
const REST_DELTA: f32 = 0.0012;
const REST_VELOCITY: f32 = 0.02;
/// 浮起投影的模糊標準差（DIP）與不透明度。
const SHADOW_SIGMA_DIP: f32 = 7.0;
const SHADOW_ALPHA: f32 = 0.2;
/// 觀察距離相對於卡片長邊的倍數與其上下限（DIP）：透視看得出來，但不會像廣角鏡頭般變形。
const DEPTH_FACTOR: f32 = 3.2;
const DEPTH_MIN_DIP: f32 = 300.0;
const DEPTH_MAX_DIP: f32 = 1000.0;

/// 一張卡片在視窗中的平放位置（DIP）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardPlace {
    /// 卡片本體（不含陰影），也是命中測試的範圍
    pub card: D2D_RECT_F,
    /// 縮圖位圖在卡片四周多出的陰影外擴邊
    pub outset: f32,
    /// 卡片圓角半徑
    pub radius: f32,
}

impl CardPlace {
    fn width(&self) -> f32 {
        (self.card.right - self.card.left).max(1.0)
    }

    fn height(&self) -> f32 {
        (self.card.bottom - self.card.top).max(1.0)
    }

    fn center(&self) -> (f32, f32) {
        (
            f32::midpoint(self.card.left, self.card.right),
            f32::midpoint(self.card.top, self.card.bottom),
        )
    }

    /// 觀察距離（DIP）。
    fn depth(&self) -> f32 {
        (self.width().max(self.height()) * DEPTH_FACTOR).clamp(DEPTH_MIN_DIP, DEPTH_MAX_DIP)
    }

    /// 位圖平放時的範圍（卡片加陰影外擴邊），與一般縮圖的 `DrawBitmap` 目標相同。
    #[must_use]
    pub fn flat_bounds(&self) -> D2D_RECT_F {
        inflate(self.card, self.outset)
    }

    /// 任何姿態都不會超出的範圍；靜態外框也在其中。
    #[must_use]
    pub fn reach(&self) -> D2D_RECT_F {
        let mut out = self.flat_bounds();
        for (nx, ny) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            for lift in [0.0, 1.0] {
                out = union(out, CardPose { nx, ny, lift }.bounds(self));
            }
        }
        out
    }
}

/// 游標相對於卡片中心的正規化位置，夾在 `-1..=1`。
#[must_use]
pub fn normalized_cursor(card: D2D_RECT_F, x: f32, y: f32) -> (f32, f32) {
    let axis = |v: f32, lo: f32, hi: f32| {
        let half = (hi - lo) * 0.5;
        if half > 0.0 && v.is_finite() {
            ((v - f32::midpoint(lo, hi)) / half).clamp(-1.0, 1.0)
        } else {
            0.0
        }
    };
    (
        axis(x, card.left, card.right),
        axis(y, card.top, card.bottom),
    )
}

/// 一張卡片目前的姿態；所有角度、縮放與投影都由這三個值推得。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardPose {
    /// 朝左右傾斜的程度（`-1..=1`）
    pub nx: f32,
    /// 朝上下傾斜的程度（`-1..=1`）
    pub ny: f32,
    /// 浮起程度（`0..=1`）
    pub lift: f32,
}

impl CardPose {
    /// 平放。
    pub const FLAT: Self = Self {
        nx: 0.0,
        ny: 0.0,
        lift: 0.0,
    };

    /// 是否平放（彈簧靜止時會精確落在目標值）。
    #[must_use]
    pub fn is_flat(&self) -> bool {
        *self == Self::FLAT
    }

    /// 繞水平軸的旋轉角（度）；正值時下緣靠近觀看者。
    #[must_use]
    pub fn rotate_x_deg(&self) -> f32 {
        -self.ny * MAX_ROTATE_X_DEG
    }

    /// 繞垂直軸的旋轉角（度）；正值時左緣靠近觀看者。
    #[must_use]
    pub fn rotate_y_deg(&self) -> f32 {
        self.nx * MAX_ROTATE_Y_DEG
    }

    /// 縮放倍率。
    #[must_use]
    pub fn scale(&self) -> f32 {
        1.0 + LIFT_SCALE_DELTA * self.lift
    }

    /// 投影位移（DIP）。
    #[must_use]
    pub fn shadow_offset(&self) -> (f32, f32) {
        (
            -self.nx * SHADOW_SHIFT_DIP,
            -self.ny * SHADOW_SHIFT_DIP + SHADOW_DROP_DIP * self.lift,
        )
    }

    /// 平放座標上的點 `(x, y)` 在這個姿態下的畫面位置（DIP），供徽章等疊加物跟著卡片移動。
    #[must_use]
    pub fn project(&self, place: &CardPlace, x: f32, y: f32) -> (f32, f32) {
        let (cx, cy) = place.center();
        let depth = place.depth();
        let (sin_a, cos_a) = self.rotate_x_deg().to_radians().sin_cos();
        let (sin_b, cos_b) = self.rotate_y_deg().to_radians().sin_cos();
        let (px, py) = (x - cx, y - cy);
        let (y1, z1) = (py * cos_a, py * sin_a);
        let (x2, z2) = (px * cos_b + z1 * sin_b, z1 * cos_b - px * sin_b);
        let w = depth / (depth - z2 - self.approach(depth)).max(1.0);
        (cx + x2 * w, cy + y1 * w)
    }

    /// 為了得到 [`Self::scale`] 的放大而朝觀看者移動的距離（與 `depth` 同單位）。
    fn approach(&self, depth: f32) -> f32 {
        depth * (1.0 - 1.0 / self.scale())
    }

    /// 這個姿態畫到的範圍（DIP）：包含傾斜後的四角、位圖自帶的陰影與浮起投影。
    #[must_use]
    pub fn bounds(&self, place: &CardPlace) -> D2D_RECT_F {
        let flat = place.flat_bounds();
        if self.is_flat() {
            return flat;
        }
        let (first_x, first_y) = self.project(place, flat.left, flat.top);
        let mut out = D2D_RECT_F {
            left: first_x,
            top: first_y,
            right: first_x,
            bottom: first_y,
        };
        for (x, y) in [
            (flat.right, flat.top),
            (flat.left, flat.bottom),
            (flat.right, flat.bottom),
        ] {
            let (px, py) = self.project(place, x, y);
            out = union(
                out,
                D2D_RECT_F {
                    left: px,
                    top: py,
                    right: px,
                    bottom: py,
                },
            );
        }
        let (dx, dy) = self.shadow_offset();
        let spread = SHADOW_SIGMA_DIP * 3.0
            + place.width().max(place.height()) * 0.5 * LIFT_SCALE_DELTA * self.lift;
        let shadow = inflate(place.card, spread);
        let shadow = D2D_RECT_F {
            left: shadow.left + dx,
            top: shadow.top + dy,
            right: shadow.right + dx,
            bottom: shadow.bottom + dy,
        };
        // 反鋸齒與取樣濾鏡會多沾到一個像素
        inflate(union(out, shadow), 1.0)
    }
}

fn inflate(r: D2D_RECT_F, by: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left - by,
        top: r.top - by,
        right: r.right + by,
        bottom: r.bottom + by,
    }
}

fn union(a: D2D_RECT_F, b: D2D_RECT_F) -> D2D_RECT_F {
    D2D_RECT_F {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

fn grow(dirty: &mut Option<D2D_RECT_F>, r: D2D_RECT_F) {
    *dirty = Some(dirty.map_or(r, |d| union(d, r)));
}

/// 單一數值的臨界阻尼彈簧。以解析解推進，任何 `dt` 都穩定且與更新率無關。
///
/// 不共用 `animator` 的彈簧：那一個把目標夾在 `0..=1`、把 `dt` 夾在 1–50 ms，這裡需要負值與精確時間。
#[derive(Debug, Clone, Copy, Default)]
struct Spring {
    value: f32,
    velocity: f32,
    target: f32,
}

impl Spring {
    fn advance(&mut self, dt: f32) {
        let delta = self.value - self.target;
        let decay = (-TILT_OMEGA * dt).exp();
        let coeff = self.velocity + TILT_OMEGA * delta;
        let next = (delta + coeff * dt) * decay;
        // 目標反向時殘餘速度可能把數值帶過目標：直接停在目標，不過衝
        if delta * next < 0.0 {
            self.snap();
            return;
        }
        self.value = self.target + next;
        self.velocity = (self.velocity - coeff * TILT_OMEGA * dt) * decay;
        if next.abs() < REST_DELTA && self.velocity.abs() < REST_VELOCITY {
            self.snap();
        }
    }

    fn snap(&mut self) {
        self.value = self.target;
        self.velocity = 0.0;
    }

    #[allow(clippy::float_cmp)] // 靜止時由 `snap` 指定為同一個值
    fn at_rest(&self) -> bool {
        self.value == self.target && self.velocity == 0.0
    }
}

/// 有姿態的一張卡片。
#[derive(Debug, Clone)]
struct ActiveCard<K> {
    key: K,
    place: CardPlace,
    /// 依序為 `nx`、`ny`、`lift`
    springs: [Spring; 3],
    last_input: Instant,
    last_step: Instant,
}

impl<K> ActiveCard<K> {
    fn retarget(&mut self, targets: [f32; 3], now: Instant) {
        let moved = self
            .springs
            .iter()
            .zip(targets)
            .any(|(s, t)| (s.target - t).abs() > f32::EPSILON);
        if !moved {
            return;
        }
        if self.at_rest() {
            // 靜止期間沒有推進過，不能把那段時間算進第一格
            self.last_step = now;
        }
        for (spring, target) in self.springs.iter_mut().zip(targets) {
            spring.target = target;
        }
        self.last_input = now;
    }

    fn advance(&mut self, now: Instant) {
        let dt = now.saturating_duration_since(self.last_step).as_secs_f32();
        self.last_step = self.last_step.max(now);
        let expired = now.saturating_duration_since(self.last_input) >= SETTLE_LIMIT;
        for spring in &mut self.springs {
            if expired {
                spring.snap();
            } else {
                spring.advance(dt);
            }
        }
    }

    fn at_rest(&self) -> bool {
        self.springs.iter().all(Spring::at_rest)
    }

    fn pose(&self) -> CardPose {
        let [nx, ny, lift] = self.springs;
        CardPose {
            nx: nx.value,
            ny: ny.value,
            lift: lift.value,
        }
    }
}

/// 一次輸入或推進的結果。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TiltUpdate {
    /// 需要重畫的範圍（DIP）；`None` 表示畫面沒有改變
    pub dirty: Option<D2D_RECT_F>,
    /// 是否還要再推進；`false` 時畫完這一次即可停用計時器
    pub animating: bool,
}

/// 整個小工具庫的傾斜狀態；`K` 是呼叫端辨識卡片的鍵。
#[derive(Debug, Clone)]
pub struct CardTiltDeck<K> {
    cards: Vec<ActiveCard<K>>,
    hovered: Option<(K, CardPlace)>,
    high_contrast: bool,
    /// 上一次更新時滑過的卡片是以靜態外框標示（系統設定可能在兩次輸入之間改變）
    bordered: bool,
}

impl<K> Default for CardTiltDeck<K> {
    fn default() -> Self {
        Self {
            cards: Vec::new(),
            hovered: None,
            high_contrast: false,
            bordered: false,
        }
    }
}

impl<K: Clone + PartialEq> CardTiltDeck<K> {
    /// 建立沒有任何姿態的狀態。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 是否以靜態外框取代傾斜（減少動態效果或高對比）。
    fn is_static(&self) -> bool {
        self.high_contrast || reduce_motion()
    }

    /// 滑鼠位於卡片 `key` 上的 `(x, y)`（DIP）。`place` 為平放位置，命中測試也用它。
    pub fn pointer_moved(
        &mut self,
        key: &K,
        place: CardPlace,
        (x, y): (f32, f32),
        high_contrast: bool,
        now: Instant,
    ) -> TiltUpdate {
        let mut dirty = None;
        self.high_contrast = high_contrast;
        let is_static = self.is_static();
        let was_static = std::mem::replace(&mut self.bordered, is_static);
        let same_card = self.hovered.as_ref().is_some_and(|(k, _)| k == key);
        if is_static {
            self.drop_poses(&mut dirty);
            if !same_card || !was_static {
                if let Some((_, old)) = &self.hovered {
                    grow(&mut dirty, old.reach());
                }
                grow(&mut dirty, place.reach());
            }
            self.hovered = Some((key.clone(), place));
            return TiltUpdate {
                dirty,
                animating: false,
            };
        }
        if let Some((_, old)) = self.hovered.as_ref().filter(|_| was_static) {
            grow(&mut dirty, old.reach());
        }
        self.hovered = Some((key.clone(), place));
        if !same_card {
            self.release_others(Some(key), now);
        }
        let (nx, ny) = normalized_cursor(place.card, x, y);
        let index = self.cards.iter().position(|c| c.key == *key);
        let index = index.unwrap_or_else(|| {
            self.make_room(&mut dirty);
            self.cards.push(ActiveCard {
                key: key.clone(),
                place,
                springs: [Spring::default(); 3],
                last_input: now,
                last_step: now,
            });
            self.cards.len() - 1
        });
        if let Some(card) = self.cards.get_mut(index) {
            card.place = place;
            card.retarget([nx, ny, 1.0], now);
        }
        self.finish(dirty)
    }

    /// 滑鼠不在任何卡片上（移到空白處、離開視窗、開始捲動或開啟面板）：所有卡片放平。
    pub fn pointer_left(&mut self, now: Instant) -> TiltUpdate {
        let mut dirty = None;
        let was_static = std::mem::take(&mut self.bordered);
        if let Some((_, old)) = self.hovered.take().filter(|_| was_static) {
            grow(&mut dirty, old.reach());
        }
        if self.is_static() {
            self.drop_poses(&mut dirty);
        } else {
            self.release_others(None, now);
        }
        self.finish(dirty)
    }

    /// 推進到 `now`（每個畫格呼叫一次）。回傳 `animating == false` 時仍要畫完這一次。
    pub fn advance(&mut self, now: Instant) -> TiltUpdate {
        let mut dirty = None;
        if self.is_static() {
            // 動畫途中才開啟「減少動態效果」：立即放平並換成外框
            self.drop_poses(&mut dirty);
            self.bordered = self.hovered.is_some();
            return TiltUpdate {
                dirty,
                animating: false,
            };
        }
        for card in &mut self.cards {
            if !card.at_rest() {
                card.advance(now);
                grow(&mut dirty, card.place.reach());
            }
        }
        self.cards.retain(|c| !(c.at_rest() && c.pose().is_flat()));
        TiltUpdate {
            dirty,
            animating: self.is_animating(),
        }
    }

    /// 立即清除所有狀態（切換分頁、清單重建、視窗隱藏）。
    pub fn reset(&mut self) -> TiltUpdate {
        let mut dirty = None;
        if let Some((_, old)) = self.hovered.take() {
            grow(&mut dirty, old.reach());
        }
        self.drop_poses(&mut dirty);
        self.bordered = false;
        TiltUpdate {
            dirty,
            animating: false,
        }
    }

    /// 卡片 `key` 目前的姿態；沒有傾斜時為 [`CardPose::FLAT`]。
    #[must_use]
    pub fn pose(&self, key: &K) -> CardPose {
        if self.is_static() {
            return CardPose::FLAT;
        }
        self.cards
            .iter()
            .find(|c| c.key == *key)
            .map_or(CardPose::FLAT, ActiveCard::pose)
    }

    /// 卡片 `key` 是否要畫靜態外框（減少動態效果或高對比時滑過的卡片）。
    #[must_use]
    pub fn emphasized(&self, key: &K) -> bool {
        self.is_static() && self.hovered.as_ref().is_some_and(|(k, _)| k == key)
    }

    /// 滑鼠目前停在哪一張卡片上。
    #[must_use]
    pub fn hovered(&self) -> Option<&K> {
        self.hovered.as_ref().map(|(k, _)| k)
    }

    /// 繪製層次：平放的卡片先畫，正在放平的其次，滑過的最後（浮起投影才不會被鄰居蓋住）。
    #[must_use]
    pub fn paint_layer(&self, key: &K) -> u8 {
        if self.hovered() == Some(key) {
            2
        } else {
            u8::from(self.cards.iter().any(|c| c.key == *key))
        }
    }

    /// 是否還有卡片在移動。
    #[must_use]
    pub fn is_animating(&self) -> bool {
        !self.is_static() && self.cards.iter().any(|c| !c.at_rest())
    }

    /// 目前有姿態的卡片數。
    #[must_use]
    pub fn active_cards(&self) -> usize {
        self.cards.len()
    }

    fn finish(&self, mut dirty: Option<D2D_RECT_F>) -> TiltUpdate {
        let animating = self.is_animating();
        for card in self.cards.iter().filter(|c| !c.at_rest()) {
            grow(&mut dirty, card.place.reach());
        }
        TiltUpdate { dirty, animating }
    }

    fn release_others(&mut self, keep: Option<&K>, now: Instant) {
        for card in &mut self.cards {
            if keep != Some(&card.key) {
                card.retarget([0.0; 3], now);
            }
        }
    }

    fn drop_poses(&mut self, dirty: &mut Option<D2D_RECT_F>) {
        for card in self.cards.drain(..) {
            grow(dirty, card.place.reach());
        }
    }

    /// 達到上限時直接放平最早離開的一張（它也最接近平放）。
    fn make_room(&mut self, dirty: &mut Option<D2D_RECT_F>) {
        while self.cards.len() >= MAX_ACTIVE_CARDS {
            let oldest = self
                .cards
                .iter()
                .enumerate()
                .min_by_key(|(_, c)| c.last_input)
                .map_or(0, |(i, _)| i);
            let gone = self.cards.remove(oldest);
            grow(dirty, gone.place.reach());
        }
    }
}

/// 效果鏈：
/// `位圖 → bitmap_scale → card_tilt`，以及
/// `外形 → shadow → shadow_place → knockout（扣除 外形 → shape_tilt）`。
struct TiltEffects {
    device: ID2D1Device,
    bitmap_scale: ID2D1Effect,
    card_tilt: ID2D1Effect,
    shadow: ID2D1Effect,
    shadow_place: ID2D1Effect,
    shape_tilt: ID2D1Effect,
    knockout: ID2D1Effect,
    /// 目前作為輸入的不透明卡片外形：外擴邊、寬、高、圓角（像素）；投影與挖空都以它為準，
    /// 只在卡片尺寸改變時重新記錄
    silhouette: Option<[f32; 4]>,
}

/// 傾斜卡片的繪製器：效果物件建立一次後重複使用，跟著裝置而不是跟著畫格。
#[derive(Default)]
pub struct TiltRenderer {
    effects: Option<TiltEffects>,
}

impl TiltRenderer {
    /// 建立尚未配置任何 GPU 資源的繪製器（第一次真的傾斜時才建立效果）。
    #[must_use]
    pub const fn new() -> Self {
        Self { effects: None }
    }

    /// 釋放效果與其參考的位圖：裝置遺失、離開小工具庫或關閉視窗時呼叫。
    pub fn release(&mut self) {
        self.effects = None;
    }

    /// 是否已建立效果物件。
    #[must_use]
    pub const fn holds_effects(&self) -> bool {
        self.effects.is_some()
    }

    /// 以姿態 `pose` 畫一張縮圖。平放時與一般縮圖的 `DrawBitmap` 完全相同。
    ///
    /// 效果無法建立時退回平放畫法，縮圖不會消失。
    ///
    /// # Errors
    /// 裝置遺失時回傳 [`RenderError::DeviceLost`]（已自行釋放效果）。
    ///
    /// # Safety
    /// `ctx` 必須位於有效的 `BeginDraw`/`EndDraw` 區間內，且 `bitmap` 屬於同一個 Direct2D 裝置。
    pub unsafe fn draw(
        &mut self,
        ctx: &ID2D1DeviceContext,
        bitmap: &ID2D1Bitmap1,
        place: &CardPlace,
        pose: CardPose,
        opacity: f32,
    ) -> Result<(), RenderError> {
        if !pose.is_flat() {
            // SAFETY: 呼叫端保證前提。
            match unsafe { self.draw_tilted(ctx, bitmap, place, pose, opacity) } {
                Ok(()) => return Ok(()),
                Err(e) => {
                    self.release();
                    if matches!(e, RenderError::DeviceLost(_)) {
                        return Err(e);
                    }
                }
            }
        }
        let dest = place.flat_bounds();
        // SAFETY: 呼叫端保證位於有效繪製階段；`dest` 在呼叫期間有效。
        unsafe {
            ctx.DrawBitmap(
                bitmap,
                Some(&raw const dest),
                opacity,
                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                None,
                None,
            );
        }
        Ok(())
    }

    /// 取得屬於 `ctx` 裝置的效果；裝置換過就重建。
    unsafe fn effects_for(
        &mut self,
        ctx: &ID2D1DeviceContext,
    ) -> Result<&mut TiltEffects, RenderError> {
        // SAFETY: `ctx` 為有效的裝置內容。
        let device = unsafe { ctx.GetDevice() }.map_err(|e| classify_dx_error("GetDevice", &e))?;
        let reusable = self
            .effects
            .take()
            .filter(|fx| fx.device.as_raw() == device.as_raw());
        let fx = match reusable {
            Some(fx) => fx,
            // SAFETY: 同上。
            None => unsafe { TiltEffects::create(ctx, device) }
                .map_err(|e| classify_dx_error("CreateEffect(tilt)", &e))?,
        };
        Ok(self.effects.insert(fx))
    }

    unsafe fn draw_tilted(
        &mut self,
        ctx: &ID2D1DeviceContext,
        bitmap: &ID2D1Bitmap1,
        place: &CardPlace,
        pose: CardPose,
        opacity: f32,
    ) -> Result<(), RenderError> {
        // SAFETY: 呼叫端保證位於有效繪製階段；裝置內容的 DPI 與變換在返回前還原，圖層成對推入彈出。
        unsafe {
            let (mut dpi_x, mut dpi_y) = (96.0_f32, 96.0_f32);
            ctx.GetDpi(&raw mut dpi_x, &raw mut dpi_y);
            let px_per_dip = dpi_x / 96.0;
            let fx = self.effects_for(ctx)?;
            fx.prepare(bitmap, place, pose, px_per_dip)
                .map_err(|e| classify_dx_error("SetValue(tilt)", &e))?;
            let card = fx
                .card_tilt
                .GetOutput()
                .map_err(|e| classify_dx_error("GetOutput(tilt)", &e))?;
            let shadow = fx
                .knockout
                .GetOutput()
                .map_err(|e| classify_dx_error("GetOutput(tilt shadow)", &e))?;

            let fading = opacity < 0.999;
            if fading {
                let layer = D2D1_LAYER_PARAMETERS1 {
                    contentBounds: pose.bounds(place),
                    geometricMask: std::mem::ManuallyDrop::new(None),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: Matrix3x2::identity(),
                    opacity: opacity.clamp(0.0, 1.0),
                    opacityBrush: std::mem::ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                };
                ctx.PushLayer(&raw const layer, None);
            }
            // 效果鏈以輸出像素運算，畫到目標時只剩平移，不再多縮放一次
            let mut previous = Matrix3x2::identity();
            ctx.GetTransform(&raw mut previous);
            let origin = place.flat_bounds();
            let world = Matrix3x2 {
                M31: (origin.left * previous.M11 + origin.top * previous.M21 + previous.M31)
                    * px_per_dip,
                M32: (origin.left * previous.M12 + origin.top * previous.M22 + previous.M32)
                    * px_per_dip,
                ..previous
            };
            // 以 DPI 而不是單位模式切換：命令清單作為效果輸入時依 DPI 點陣化，不看單位模式
            ctx.SetDpi(96.0, 96.0);
            ctx.SetTransform(&raw const world);
            for image in [&shadow, &card] {
                ctx.DrawImage(
                    image,
                    None,
                    None,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    D2D1_COMPOSITE_MODE_SOURCE_OVER,
                );
            }
            ctx.SetDpi(dpi_x, dpi_y);
            ctx.SetTransform(&raw const previous);
            if fading {
                ctx.PopLayer();
            }
        }
        Ok(())
    }
}

/// 效果屬性的索引；常數都不為負，萬一不合法時交給 Direct2D 回報錯誤。
fn property(index: i32) -> u32 {
    u32::try_from(index).unwrap_or(u32::MAX)
}

/// 設定效果屬性；`values` 為緊密排列的浮點數。
unsafe fn set_floats(
    effect: &ID2D1Effect,
    index: i32,
    values: &[f32],
) -> windows::core::Result<()> {
    let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    // SAFETY: `effect` 有效；位元組長度由 Direct2D 依屬性型別檢查，不符時回傳錯誤。
    unsafe { effect.SetValue(property(index), D2D1_PROPERTY_TYPE_UNKNOWN, &bytes) }
}

/// 設定列舉型的效果屬性。
unsafe fn set_enum(effect: &ID2D1Effect, index: i32, value: i32) -> windows::core::Result<()> {
    // SAFETY: 同 [`set_floats`]。
    unsafe {
        effect.SetValue(
            property(index),
            D2D1_PROPERTY_TYPE_UNKNOWN,
            &value.to_le_bytes(),
        )
    }
}

impl TiltEffects {
    unsafe fn create(ctx: &ID2D1DeviceContext, device: ID2D1Device) -> windows::core::Result<Self> {
        // SAFETY: `ctx` 為有效的裝置內容；效果之間的連接由 Direct2D 持有參考。
        unsafe {
            let new = |id: &GUID| ctx.CreateEffect(&raw const *id);
            let fx = Self {
                device,
                bitmap_scale: new(&CLSID_D2D1Scale)?,
                card_tilt: new(&CLSID_D2D13DPerspectiveTransform)?,
                shadow: new(&CLSID_D2D1Shadow)?,
                shadow_place: new(&CLSID_D2D12DAffineTransform)?,
                shape_tilt: new(&CLSID_D2D13DPerspectiveTransform)?,
                knockout: new(&CLSID_D2D1Composite)?,
                silhouette: None,
            };
            set_enum(
                &fx.bitmap_scale,
                D2D1_SCALE_PROP_INTERPOLATION_MODE.0,
                D2D1_SCALE_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC.0,
            )?;
            for tilt in [&fx.card_tilt, &fx.shape_tilt] {
                set_enum(
                    tilt,
                    D2D1_3DPERSPECTIVETRANSFORM_PROP_INTERPOLATION_MODE.0,
                    D2D1_3DPERSPECTIVETRANSFORM_INTERPOLATION_MODE_CUBIC.0,
                )?;
            }
            set_enum(
                &fx.knockout,
                D2D1_COMPOSITE_PROP_MODE.0,
                D2D1_COMPOSITE_MODE_DESTINATION_OUT.0,
            )?;
            fx.card_tilt
                .SetInput(0, &fx.bitmap_scale.GetOutput()?, true);
            fx.shadow_place.SetInput(0, &fx.shadow.GetOutput()?, true);
            fx.knockout.SetInput(0, &fx.shadow_place.GetOutput()?, true);
            fx.knockout.SetInput(1, &fx.shape_tilt.GetOutput()?, true);
            Ok(fx)
        }
    }

    /// 更新這張卡片的外形、位圖與姿態。座標為輸出像素，原點在位圖平放時的左上角。
    unsafe fn prepare(
        &mut self,
        bitmap: &ID2D1Bitmap1,
        place: &CardPlace,
        pose: CardPose,
        s: f32,
    ) -> windows::core::Result<()> {
        let outset = place.outset * s;
        let (w, h) = (place.width() * s, place.height() * s);
        let center = [outset + w * 0.5, outset + h * 0.5];
        // SAFETY: 所有效果與 `bitmap` 屬於同一個裝置（由 `effects_for` 與呼叫端保證）。
        unsafe {
            self.set_silhouette([outset, w, h, place.radius * s])?;

            let size = bitmap.GetPixelSize();
            #[allow(clippy::cast_precision_loss)]
            let (bw, bh) = (size.width.max(1) as f32, size.height.max(1) as f32);
            self.bitmap_scale.SetInput(0, bitmap, true);
            set_floats(
                &self.bitmap_scale,
                D2D1_SCALE_PROP_SCALE.0,
                &[(w + outset * 2.0) / bw, (h + outset * 2.0) / bh],
            )?;

            let depth = place.depth() * s;
            let rotation = [pose.rotate_x_deg(), pose.rotate_y_deg(), 0.0];
            for tilt in [&self.card_tilt, &self.shape_tilt] {
                set_floats(tilt, D2D1_3DPERSPECTIVETRANSFORM_PROP_DEPTH.0, &[depth])?;
                set_floats(
                    tilt,
                    D2D1_3DPERSPECTIVETRANSFORM_PROP_PERSPECTIVE_ORIGIN.0,
                    &center,
                )?;
                set_floats(
                    tilt,
                    D2D1_3DPERSPECTIVETRANSFORM_PROP_ROTATION_ORIGIN.0,
                    &[center[0], center[1], 0.0],
                )?;
                set_floats(tilt, D2D1_3DPERSPECTIVETRANSFORM_PROP_ROTATION.0, &rotation)?;
                set_floats(
                    tilt,
                    D2D1_3DPERSPECTIVETRANSFORM_PROP_GLOBAL_OFFSET.0,
                    &[0.0, 0.0, pose.approach(depth)],
                )?;
            }

            let lift = pose.lift.clamp(0.0, 1.0);
            set_floats(
                &self.shadow,
                D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION.0,
                &[SHADOW_SIGMA_DIP * s],
            )?;
            set_floats(
                &self.shadow,
                D2D1_SHADOW_PROP_COLOR.0,
                &[0.0, 0.0, 0.0, SHADOW_ALPHA * lift],
            )?;
            let (dx, dy) = pose.shadow_offset();
            let k = pose.scale();
            set_floats(
                &self.shadow_place,
                D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0,
                &[
                    k,
                    0.0,
                    0.0,
                    k,
                    center[0] * (1.0 - k) + dx * s,
                    center[1] * (1.0 - k) + dy * s,
                ],
            )
        }
    }

    /// 卡片外形改變時重新記錄命令清單；以獨立的裝置內容記錄，不動到正在繪製的目標與裁切。
    #[allow(clippy::float_cmp)] // 同一張卡片算出的值逐位元相同；不同時重建即可
    unsafe fn set_silhouette(&mut self, key: [f32; 4]) -> windows::core::Result<()> {
        if self.silhouette == Some(key) {
            return Ok(());
        }
        let [outset, w, h, radius] = key;
        // SAFETY: 於同一個裝置建立的獨立裝置內容；`BeginDraw`/`EndDraw` 成對，清單關閉後才作為輸入。
        unsafe {
            let ctx = self
                .device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let list = ctx.CreateCommandList()?;
            ctx.SetTarget(&list);
            let black = D2D1_COLOR_F {
                a: 1.0,
                ..D2D1_COLOR_F::default()
            };
            let brush = ctx.CreateSolidColorBrush(&raw const black, None)?;
            let shape = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: outset,
                    top: outset,
                    right: outset + w,
                    bottom: outset + h,
                },
                radiusX: radius,
                radiusY: radius,
            };
            ctx.BeginDraw();
            ctx.FillRoundedRectangle(&raw const shape, &brush);
            ctx.EndDraw(None, None)?;
            ctx.SetTarget(None);
            list.Close()?;
            self.shadow.SetInput(0, &list, true);
            self.shape_tilt.SetInput(0, &list, true);
            self.silhouette = Some(key);
        }
        Ok(())
    }
}

/// 減少動態效果與高對比時的靜態外框：貼著卡片內緣，不改變卡片的位置與大小。
///
/// # Errors
/// 無法建立筆刷時回傳錯誤。
///
/// # Safety
/// `ctx` 必須位於有效的 `BeginDraw`/`EndDraw` 區間內。
pub unsafe fn draw_static_emphasis(
    ctx: &ID2D1DeviceContext,
    place: &CardPlace,
    color: ColorRgba,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證前提。
    unsafe { stroke_inset_rounded(ctx, place.card, place.radius, color, EMPHASIS_WIDTH_DIP) }
}

/// 展示架卡片的身分：套件 ID、樣子與尺寸。與縮圖內容和清單索引無關。
pub(super) type ShelfCardId = (String, WidgetLook, WidgetSize);

/// 小工具庫展示架的傾斜：動態、繪製器與最後的游標位置。
#[derive(Default)]
pub(super) struct ShelfTilt {
    pub(super) deck: CardTiltDeck<ShelfCardId>,
    pub(super) renderer: TiltRenderer,
    pointer: (f32, f32),
}

impl ShelfTilt {
    /// 立即放平並釋放效果：離開小工具庫、關閉視窗。
    pub(super) fn release(&mut self) {
        self.deck.reset();
        self.renderer.release();
    }
}

/// 展示架卡片在畫面上的平放位置；`outset` 與圓角依顯示比例由桌面卡片換算。
pub(super) fn shelf_card_place(card: D2D_RECT_F, size: WidgetSize) -> CardPlace {
    let scale = (card.right - card.left) / size.dip_dimensions().0.max(1.0);
    CardPlace {
        card,
        outset: THUMB_OUTSET_DIP * scale,
        radius: CARD_CORNER_RADIUS_DIP * scale,
    }
}

impl ManagerUiState {
    /// 第 `w` 個小工具在展示架上以 `look`、`size` 顯示的那張卡片。
    pub(super) fn shelf_card_id(
        &self,
        w: usize,
        look: &WidgetLook,
        size: WidgetSize,
    ) -> Option<ShelfCardId> {
        let package = self.widgets.get(w)?.manifest.widget.id.clone();
        Some((package, look.clone(), size))
    }

    /// `(x, y)` 命中 `hit` 時可以傾斜的卡片。視窗不在前景、開著面板或正按著滑鼠時沒有。
    fn tiltable_card(&self, hit: Option<&HitId>) -> Option<(ShelfCardId, CardPlace)> {
        let Some(HitId::ShelfCard(w, look, size)) = hit else {
            return None;
        };
        let ready = self.active_tab == MANAGER_TAB_GALLERY
            && self.window_active
            && self.consent.is_none()
            && self.press.pressed.is_none();
        if !ready {
            return None;
        }
        let zone = self.hits.iter().rev().find(|z| Some(&z.id) == hit)?;
        Some((
            self.shelf_card_id(*w, look, *size)?,
            shelf_card_place(zone.rect, *size),
        ))
    }

    /// 滑鼠移到 `(x, y)`（命中 `hit`）：更新展示架卡片的傾斜。
    /// 回傳是否要立刻重畫一次（靜態外框出現或消失）；傾斜本身由動畫計時器重畫。
    pub(super) fn point_shelf_card(
        &mut self,
        hit: Option<&HitId>,
        (x, y): (f32, f32),
        now: Instant,
    ) -> bool {
        self.shelf_tilt.pointer = (x, y);
        let update = match self.tiltable_card(hit) {
            Some((id, place)) => {
                let high_contrast = self.theme == ThemeMode::HighContrast;
                self.shelf_tilt
                    .deck
                    .pointer_moved(&id, place, (x, y), high_contrast, now)
            }
            None => self.shelf_tilt.deck.pointer_left(now),
        };
        self.request_tilt_frames(update, now);
        !update.animating && update.dirty.is_some()
    }

    /// 結束展示架卡片的滑過狀態，卡片以彈簧放平。開始拖曳卡片、捲動或滑鼠離開視窗時呼叫；
    /// 回傳是否要立刻重畫一次。重複呼叫無副作用。
    pub(super) fn end_card_hover(&mut self, now: Instant) -> bool {
        let update = self.shelf_tilt.deck.pointer_left(now);
        self.request_tilt_frames(update, now);
        !update.animating && update.dirty.is_some()
    }

    /// 每次重畫後確認滑過的卡片仍在游標底下。捲動、搜尋、換模式、開啟面板、按下滑鼠或視窗離開前景
    /// 都會重畫，因此不必在各處分別結束滑過狀態。
    pub(super) fn recheck_card_hover(&mut self, now: Instant) {
        if self.active_tab != MANAGER_TAB_GALLERY {
            self.shelf_tilt.release();
            return;
        }
        let Some(hovered) = self.shelf_tilt.deck.hovered() else {
            return;
        };
        let (x, y) = self.shelf_tilt.pointer;
        let under = self.tiltable_card(self.hit_at(x, y).as_ref());
        if under.is_none_or(|(id, _)| id != *hovered) && self.end_card_hover(now) {
            // 靜態外框已經畫在這一格：再要一格把它擦掉
            self.request_tilt_frame(now);
        }
    }

    fn request_tilt_frames(&mut self, update: TiltUpdate, now: Instant) {
        if update.animating {
            self.request_tilt_frame(now);
        }
    }

    fn request_tilt_frame(&mut self, now: Instant) {
        if !self.animating {
            // 其他彈簧也用 `last_frame` 計算間隔：閒置的時間不能算進第一格
            self.last_frame = now;
            self.animating = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::SharedGpuDevice;
    use crate::painter::OffscreenFrame;
    use crate::{OffscreenRenderer, RenderPacket};
    use deskkit_common::{SemanticColor, ThemeMode, UiNode};
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1_BITMAP_OPTIONS, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ,
        D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
        D2D1_MAP_OPTIONS_READ,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

    const PLACE: CardPlace = CardPlace {
        card: D2D_RECT_F {
            left: 60.0,
            top: 50.0,
            right: 260.0,
            bottom: 150.0,
        },
        outset: 10.0,
        radius: 13.6,
    };

    fn place_at(left: f32) -> CardPlace {
        CardPlace {
            card: D2D_RECT_F {
                left,
                right: left + 200.0,
                ..PLACE.card
            },
            ..PLACE
        }
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    /// 以固定間隔推進到靜止，回傳經過的時間。
    fn settle(deck: &mut CardTiltDeck<u32>, start: Instant, step: Duration) -> Duration {
        let mut elapsed = Duration::ZERO;
        while deck.is_animating() {
            elapsed += step;
            assert!(elapsed < Duration::from_secs(2), "never settles");
            deck.advance(start + elapsed);
        }
        elapsed
    }

    #[test]
    fn full_pose_matches_the_spec_at_centre_edges_and_corners() {
        // (游標, 旋轉 X, 旋轉 Y, 投影 X, 投影 Y)
        let cases = [
            ((160.0, 100.0), 0.0, 0.0, 0.0, 8.0),
            ((260.0, 100.0), 0.0, 6.5, -6.0, 8.0),
            ((60.0, 100.0), 0.0, -6.5, 6.0, 8.0),
            ((160.0, 50.0), 5.5, 0.0, 0.0, 14.0),
            ((160.0, 150.0), -5.5, 0.0, 0.0, 2.0),
            ((260.0, 150.0), -5.5, 6.5, -6.0, 2.0),
            ((60.0, 50.0), 5.5, -6.5, 6.0, 14.0),
            // 卡片外的座標夾在邊緣
            ((900.0, -900.0), 5.5, 6.5, -6.0, 14.0),
        ];
        for (cursor, rx, ry, sx, sy) in cases {
            let mut deck = CardTiltDeck::new();
            let start = Instant::now();
            deck.pointer_moved(&1, PLACE, cursor, false, start);
            settle(&mut deck, start, ms(16));
            let pose = deck.pose(&1);
            assert!(near(pose.rotate_x_deg(), rx), "{cursor:?} {pose:?}");
            assert!(near(pose.rotate_y_deg(), ry), "{cursor:?} {pose:?}");
            assert!(near(pose.scale(), 1.022));
            let (dx, dy) = pose.shadow_offset();
            assert!(near(dx, sx) && near(dy, sy), "{cursor:?} {dx} {dy}");
        }
    }

    #[test]
    fn card_faces_the_cursor_so_the_near_edge_recedes() {
        let pose = CardPose {
            nx: 1.0,
            ny: 0.0,
            lift: 1.0,
        };
        let edge = |x: f32| pose.project(&PLACE, x, 150.0).1 - pose.project(&PLACE, x, 50.0).1;
        assert!(edge(260.0) < edge(60.0), "edge under the cursor is shorter");
        // 中心不動；浮起不旋轉時就是單純的等比放大
        let (cx, cy) = pose.project(&PLACE, 160.0, 100.0);
        assert!(near(cx, 160.0) && near(cy, 100.0));
        let lifted = CardPose {
            nx: 0.0,
            ny: 0.0,
            lift: 1.0,
        };
        let (x, y) = lifted.project(&PLACE, 260.0, 150.0);
        assert!((x - 262.2).abs() < 0.01 && (y - 151.1).abs() < 0.01);
    }

    #[test]
    fn frame_rate_does_not_change_the_motion() {
        let start = Instant::now();
        let run = |step_us: u64| {
            let mut deck = CardTiltDeck::new();
            deck.pointer_moved(&1, PLACE, (240.0, 60.0), false, start);
            let mut t = Duration::ZERO;
            while t < ms(100) {
                t += Duration::from_micros(step_us);
                deck.advance(start + t);
            }
            let midway = deck.pose(&1);
            settle(&mut deck, start + t, Duration::from_micros(step_us));
            (midway, deck.pose(&1))
        };
        let (mid_60, end_60) = run(20_000);
        let (mid_120, end_120) = run(10_000);
        let (mid_slow, end_slow) = run(100_000);
        for mid in [mid_120, mid_slow] {
            assert!(near(mid_60.nx, mid.nx) && near(mid_60.ny, mid.ny));
            assert!(near(mid_60.lift, mid.lift));
        }
        assert!(mid_60.nx > 0.3 && mid_60.nx < 0.8, "still moving at 100 ms");
        assert_eq!(end_60, end_120);
        assert_eq!(end_60, end_slow);
        // 實際的 60 與 120 Hz 節拍也落在同一個姿態
        assert_eq!(run(16_667).1, run(8_333).1);
    }

    #[test]
    fn never_overshoots_and_moves_monotonically() {
        let start = Instant::now();
        let mut deck = CardTiltDeck::new();
        deck.pointer_moved(&1, PLACE, (260.0, 150.0), false, start);
        let mut previous = CardPose::FLAT;
        for i in 1..=50 {
            deck.advance(start + ms(8 * i));
            let pose = deck.pose(&1);
            assert!(pose.nx >= previous.nx && pose.nx <= 1.0);
            assert!(pose.lift >= previous.lift && pose.lift <= 1.0);
            previous = pose;
        }
        // 移動途中目標不斷反向也不會超過極限姿態，收斂後精確停在最後的目標
        let mut t = start + ms(400);
        for i in 0..60_u8 {
            t += ms(16);
            let x = if i % 5 < 2 { 60.0 } else { 260.0 };
            deck.pointer_moved(&1, PLACE, (x, 100.0), false, t);
            deck.advance(t);
            assert!(deck.pose(&1).nx.abs() <= 1.0);
        }
    }

    #[test]
    fn retarget_across_the_goal_stops_at_the_goal() {
        let mut spring = Spring {
            value: 0.1,
            velocity: -30.0,
            target: 0.0,
        };
        spring.advance(0.016);
        assert!(spring.at_rest() && spring.value == 0.0);
    }

    #[test]
    fn idle_within_400_ms_of_the_last_input_at_any_frame_rate() {
        for step_ms in [4, 8, 16, 33] {
            let start = Instant::now();
            let mut deck = CardTiltDeck::new();
            // 最壞情況：高速掃過之後停在對角
            let mut t = start;
            for x in [60.0, 260.0, 60.0, 260.0] {
                deck.pointer_moved(&1, PLACE, (x, 50.0), false, t);
                t += ms(16);
                deck.advance(t);
            }
            deck.pointer_moved(&1, PLACE, (60.0, 150.0), false, t);
            let took = settle(&mut deck, t, ms(step_ms));
            assert!(took <= ms(400), "{step_ms} ms steps took {took:?}");
            // 靜止後沒有任何重畫要求；游標沒動也不重新開始
            assert_eq!(deck.advance(t + ms(500)), TiltUpdate::default());
            let same = deck.pointer_moved(&1, PLACE, (60.0, 150.0), false, t + ms(600));
            assert_eq!(same, TiltUpdate::default());

            let left = deck.pointer_left(t + ms(1000));
            assert!(left.animating && left.dirty.is_some());
            let took = settle(&mut deck, t + ms(1000), ms(step_ms));
            assert!(took <= ms(400));
            assert!(deck.pose(&1).is_flat());
            assert_eq!(deck.active_cards(), 0);
        }
    }

    #[test]
    fn deadline_snap_is_invisible() {
        // 時限到期時的殘差必須小到看不出跳動：全行程 (−1 → 1) 剩不到 0.03 度
        let mut spring = Spring {
            value: -1.0,
            velocity: 0.0,
            target: 1.0,
        };
        spring.advance(SETTLE_LIMIT.as_secs_f32());
        assert!((1.0 - spring.value) * MAX_ROTATE_Y_DEG < 0.03);
    }

    #[test]
    fn waking_after_a_long_rest_starts_from_the_current_pose() {
        let start = Instant::now();
        let mut deck = CardTiltDeck::new();
        deck.pointer_moved(&1, PLACE, (160.0, 100.0), false, start);
        settle(&mut deck, start, ms(16));
        let later = start + Duration::from_secs(30);
        deck.pointer_moved(&1, PLACE, (260.0, 100.0), false, later);
        deck.advance(later + ms(8));
        assert!(deck.pose(&1).nx < 0.1, "no jump after an idle period");
    }

    #[test]
    fn switching_cards_returns_the_old_one_while_the_new_one_rises() {
        let start = Instant::now();
        let mut deck = CardTiltDeck::new();
        deck.pointer_moved(&1, PLACE, (260.0, 100.0), false, start);
        settle(&mut deck, start, ms(16));
        let t = start + ms(1000);
        let other = place_at(300.0);
        let update = deck.pointer_moved(&2, other, (310.0, 100.0), false, t);
        let dirty = update.dirty.expect("both cards need repainting");
        assert!(dirty.left <= PLACE.card.left && dirty.right >= other.card.right);
        deck.advance(t + ms(60));
        assert!(deck.pose(&1).lift < 1.0 && deck.pose(&1).lift > 0.0);
        assert!(deck.pose(&2).lift > 0.0 && deck.pose(&2).lift < 1.0);
        let took = settle(&mut deck, t + ms(60), ms(8));
        assert!(took + ms(60) <= ms(400));
        assert!(deck.pose(&1).is_flat());
        assert!(near(deck.pose(&2).lift, 1.0));
        assert_eq!(deck.active_cards(), 1);
    }

    #[test]
    fn sweeping_over_many_cards_keeps_a_bounded_number_active() {
        let start = Instant::now();
        let mut deck = CardTiltDeck::new();
        for i in 0..40_u32 {
            let t = start + ms(u64::from(i) * 5);
            deck.pointer_moved(&i, PLACE, (200.0, 70.0), false, t);
            deck.advance(t);
            assert!(deck.active_cards() <= MAX_ACTIVE_CARDS);
        }
        deck.advance(start + ms(210));
        assert!(
            deck.pose(&39).lift > 0.0,
            "the hovered card is never evicted"
        );
    }

    #[test]
    fn high_contrast_uses_a_static_border() {
        let now = Instant::now();
        let mut deck = CardTiltDeck::new();
        let update = deck.pointer_moved(&1, PLACE, (260.0, 100.0), true, now);
        assert!(!update.animating && update.dirty.is_some());
        assert!(deck.emphasized(&1) && !deck.emphasized(&2));
        assert!(deck.pose(&1).is_flat());
        // 在同一張卡片上移動不必重畫
        let update = deck.pointer_moved(&1, PLACE, (100.0, 60.0), true, now);
        assert_eq!(update, TiltUpdate::default());
        let update = deck.pointer_left(now);
        assert!(!update.animating && update.dirty.is_some());
        assert!(!deck.emphasized(&1));
    }

    #[test]
    fn reset_clears_everything_at_once() {
        let now = Instant::now();
        let mut deck = CardTiltDeck::new();
        deck.pointer_moved(&1, PLACE, (260.0, 100.0), false, now);
        deck.advance(now + ms(50));
        assert!(deck.reset().dirty.is_some());
        assert!(!deck.is_animating() && deck.pose(&1).is_flat());
        assert_eq!(deck.reset(), TiltUpdate::default());
    }

    #[test]
    fn reach_covers_every_pose() {
        let reach = PLACE.reach();
        for ix in -10..=10_i8 {
            for iy in -10..=10_i8 {
                for il in 0..=5_i8 {
                    let pose = CardPose {
                        nx: f32::from(ix) / 10.0,
                        ny: f32::from(iy) / 10.0,
                        lift: f32::from(il) / 5.0,
                    };
                    let b = pose.bounds(&PLACE);
                    assert!(
                        b.left >= reach.left - 0.01
                            && b.top >= reach.top - 0.01
                            && b.right <= reach.right + 0.01
                            && b.bottom <= reach.bottom + 0.01,
                        "{pose:?} {b:?} outside {reach:?}"
                    );
                }
            }
        }
    }

    // ---- 離屏繪製 ----

    const CANVAS_DIP: (f32, f32) = (320.0, 200.0);

    fn props(options: D2D1_BITMAP_OPTIONS) -> D2D1_BITMAP_PROPERTIES1 {
        D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: options,
            ..Default::default()
        }
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn px(v: f32) -> u32 {
        v.round() as u32
    }

    /// 在新的裝置內容上畫一格並回讀像素（與實機相同：每一格的裝置內容都不同）。
    fn capture(
        gpu: &SharedGpuDevice,
        (w, h): (f32, f32),
        scale: f32,
        draw: &mut dyn FnMut(&ID2D1DeviceContext),
    ) -> OffscreenFrame {
        let size = D2D_SIZE_U {
            width: px(w * scale),
            height: px(h * scale),
        };
        // SAFETY: 目標與暫存位圖屬於同一個裝置；`BeginDraw`/`EndDraw`、`Map`/`Unmap` 成對。
        unsafe {
            let ctx = gpu
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .expect("context");
            let target = ctx
                .CreateBitmap(size, None, 0, &props(D2D1_BITMAP_OPTIONS_TARGET))
                .expect("target");
            ctx.SetTarget(&target);
            ctx.SetDpi(96.0 * scale, 96.0 * scale);
            ctx.BeginDraw();
            ctx.Clear(None);
            draw(&ctx);
            ctx.EndDraw(None, None).expect("end draw");
            let staging = ctx
                .CreateBitmap(
                    size,
                    None,
                    0,
                    &props(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW),
                )
                .expect("staging");
            staging.CopyFromBitmap(None, &target, None).expect("copy");
            let mapped = staging.Map(D2D1_MAP_OPTIONS_READ).expect("map");
            let row = size.width as usize * 4;
            let mut bgra_pixels = Vec::with_capacity(row * size.height as usize);
            for y in 0..size.height as usize {
                bgra_pixels.extend_from_slice(std::slice::from_raw_parts(
                    mapped.bits.add(y * mapped.pitch as usize),
                    row,
                ));
            }
            staging.Unmap().expect("unmap");
            OffscreenFrame {
                width_px: size.width,
                height_px: size.height,
                bgra_pixels,
            }
        }
    }

    /// 由像素建立位圖；`density` 為每 DIP 的像素數。
    fn upload(gpu: &SharedGpuDevice, frame: &OffscreenFrame) -> ID2D1Bitmap1 {
        // SAFETY: 像素緩衝區長度為 寬 × 高 × 4，呼叫期間有效；Direct2D 會複製內容。
        unsafe {
            gpu.d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .expect("context")
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: frame.width_px,
                        height: frame.height_px,
                    },
                    Some(frame.bgra_pixels.as_ptr().cast()),
                    frame.width_px * 4,
                    &props(D2D1_BITMAP_OPTIONS_NONE),
                )
                .expect("bitmap")
        }
    }

    /// 紅色矩形卡片：外擴邊透明，本體不透明度為 `alpha`。
    fn red_card(gpu: &SharedGpuDevice, density: f32, alpha: f32) -> ID2D1Bitmap1 {
        let (w, h) = (PLACE.width(), PLACE.height());
        let size = (w + PLACE.outset * 2.0, h + PLACE.outset * 2.0);
        let frame = capture(gpu, size, density, &mut |ctx| {
            let color = D2D1_COLOR_F {
                r: 1.0,
                a: alpha,
                ..Default::default()
            };
            // SAFETY: 位於 `capture` 的繪製區間內。
            unsafe {
                let brush = ctx.CreateSolidColorBrush(&raw const color, None);
                ctx.FillRectangle(
                    &D2D_RECT_F {
                        left: PLACE.outset,
                        top: PLACE.outset,
                        right: PLACE.outset + w,
                        bottom: PLACE.outset + h,
                    },
                    &brush.expect("brush"),
                );
            }
        });
        upload(gpu, &frame)
    }

    fn square_place() -> CardPlace {
        CardPlace {
            radius: 0.0,
            ..PLACE
        }
    }

    fn render(
        gpu: &SharedGpuDevice,
        renderer: &mut TiltRenderer,
        bitmap: &ID2D1Bitmap1,
        pose: CardPose,
        scale: f32,
        opacity: f32,
    ) -> OffscreenFrame {
        capture(gpu, CANVAS_DIP, scale, &mut |ctx| {
            // SAFETY: 位於 `capture` 的繪製區間內，位圖屬於同一個裝置。
            unsafe { renderer.draw(ctx, bitmap, &square_place(), pose, opacity) }.expect("draw");
        })
    }

    const CORNERS: [CardPose; 4] = [
        CardPose {
            nx: 1.0,
            ny: 1.0,
            lift: 1.0,
        },
        CardPose {
            nx: -1.0,
            ny: 1.0,
            lift: 1.0,
        },
        CardPose {
            nx: 1.0,
            ny: -1.0,
            lift: 1.0,
        },
        CardPose {
            nx: -1.0,
            ny: -1.0,
            lift: 1.0,
        },
    ];

    /// 點到凸四邊形各邊的最小有號距離（正值在內側）。
    fn inside_distance(quad: &[(f32, f32); 4], x: f32, y: f32) -> f32 {
        (0..4)
            .map(|i| {
                let (ax, ay) = quad[i];
                let (bx, by) = quad[(i + 1) % 4];
                let (ex, ey) = (bx - ax, by - ay);
                (ex * (y - ay) - ey * (x - ax)) / ex.hypot(ey)
            })
            .fold(f32::INFINITY, f32::min)
    }

    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn tilted_card_lands_where_the_maths_says_and_inside_the_bounds() {
        let gpu = SharedGpuDevice::new_warp().expect("warp");
        let mut renderer = TiltRenderer::new();
        // 位圖密度與輸出不同（縮圖常以較高密度產生）也必須對齊
        for (scale, density) in [(1.0, 1.0), (1.5, 1.5), (1.5, 2.2)] {
            let bitmap = red_card(&gpu, density, 1.0);
            for pose in CORNERS {
                let place = square_place();
                let frame = render(&gpu, &mut renderer, &bitmap, pose, scale, 1.0);
                let c = place.card;
                let quad = [
                    (c.left, c.top),
                    (c.right, c.top),
                    (c.right, c.bottom),
                    (c.left, c.bottom),
                ]
                .map(|(x, y)| pose.project(&place, x, y));
                let bounds = pose.bounds(&place);
                let mut shadow_seen = false;
                for y in 0..frame.height_px {
                    for x in 0..frame.width_px {
                        let (dx, dy) = ((x as f32 + 0.5) / scale, (y as f32 + 0.5) / scale);
                        let (_, _, r, a) = frame.pixel_bgra(x, y).expect("pixel");
                        let depth = inside_distance(&quad, dx, dy);
                        if depth > 1.2 {
                            assert!(r > 240, "hole at {dx},{dy} for {pose:?}: r={r}");
                        } else if depth < -1.2 {
                            assert!(r < 16, "card outside its quad at {dx},{dy}: r={r}");
                            shadow_seen |= a > 20;
                        }
                        if dx < bounds.left
                            || dx > bounds.right
                            || dy < bounds.top
                            || dy > bounds.bottom
                        {
                            assert_eq!(a, 0, "ink outside bounds at {dx},{dy}");
                        }
                    }
                }
                assert!(shadow_seen, "soft shadow is drawn");
            }
        }
    }

    #[test]
    fn flat_pose_is_the_ordinary_bitmap_path() {
        let gpu = SharedGpuDevice::new_warp().expect("warp");
        let bitmap = red_card(&gpu, 1.5, 0.8);
        let mut renderer = TiltRenderer::new();
        let ours = render(&gpu, &mut renderer, &bitmap, CardPose::FLAT, 1.5, 1.0);
        assert!(!renderer.holds_effects(), "no effect objects at rest");
        let plain = capture(&gpu, CANVAS_DIP, 1.5, &mut |ctx| {
            let dest = PLACE.flat_bounds();
            // SAFETY: 位於 `capture` 的繪製區間內。
            unsafe {
                ctx.DrawBitmap(
                    &bitmap,
                    Some(&raw const dest),
                    1.0,
                    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                    None,
                    None,
                );
            }
        });
        assert_eq!(ours.bgra_pixels, plain.bgra_pixels);
    }

    #[test]
    fn shadow_never_shows_through_a_translucent_card() {
        let gpu = SharedGpuDevice::new_warp().expect("warp");
        let mut renderer = TiltRenderer::new();
        for scale in [1.0, 1.5] {
            let bitmap = red_card(&gpu, scale, 0.3);
            for pose in CORNERS {
                let frame = render(&gpu, &mut renderer, &bitmap, pose, scale, 1.0);
                for (x, y) in [(66.0, 56.0), (160.0, 100.0), (254.0, 144.0)] {
                    let (_, _, _, a) = frame
                        .pixel_bgra(px(x * scale), px(y * scale))
                        .expect("pixel");
                    assert!((74..=79).contains(&a), "{pose:?} {x},{y}: alpha {a}");
                }
            }
        }
    }

    #[test]
    fn opacity_fades_the_whole_tilted_card() {
        let gpu = SharedGpuDevice::new_warp().expect("warp");
        let bitmap = red_card(&gpu, 1.0, 1.0);
        let mut renderer = TiltRenderer::new();
        let frame = render(&gpu, &mut renderer, &bitmap, CORNERS[0], 1.0, 0.5);
        let (_, _, r, _) = frame.pixel_bgra(160, 100).expect("pixel");
        assert!((125..=130).contains(&r), "r={r}");
    }

    #[test]
    fn effects_are_reused_and_several_cards_share_one_frame() {
        let gpu = SharedGpuDevice::new_warp().expect("warp");
        let bitmap = red_card(&gpu, 1.0, 1.0);
        let mut renderer = TiltRenderer::new();
        let alone = render(&gpu, &mut renderer, &bitmap, CORNERS[0], 1.5, 1.0);
        let first = renderer.effects.as_ref().map(|fx| fx.card_tilt.as_raw());
        let second = place_at(400.0);
        let square = |p: CardPlace| CardPlace { radius: 0.0, ..p };
        let both = capture(&gpu, (680.0, 200.0), 1.5, &mut |ctx| {
            // SAFETY: 位於 `capture` 的繪製區間內。
            unsafe {
                let mut one = |place: CardPlace, pose| {
                    renderer
                        .draw(ctx, &bitmap, &square(place), pose, 1.0)
                        .expect("draw");
                };
                one(PLACE, CORNERS[0]);
                one(second, CORNERS[3]);
                // 變換與DPI 已還原：後續內容仍以 DIP 畫在原位
                let mut m = Matrix3x2::identity();
                ctx.GetTransform(&raw mut m);
                assert_eq!(m, Matrix3x2::identity());
                let (mut dpi_x, mut dpi_y) = (0.0_f32, 0.0_f32);
                ctx.GetDpi(&raw mut dpi_x, &raw mut dpi_y);
                assert_eq!((dpi_x, dpi_y), (144.0, 144.0));
            }
        });
        assert_eq!(
            first,
            renderer.effects.as_ref().map(|fx| fx.card_tilt.as_raw())
        );
        // 第二張卡片的設定沒有影響同一格裡先畫的第一張
        for y in 0..alone.height_px {
            for x in 0..alone.width_px {
                assert_eq!(alone.pixel_bgra(x, y), both.pixel_bgra(x, y), "{x},{y}");
            }
        }
        renderer.release();
        assert!(!renderer.holds_effects());
        let again = render(&gpu, &mut renderer, &bitmap, CORNERS[0], 1.5, 1.0);
        assert_eq!(again.bgra_pixels, alone.bgra_pixels);
    }

    #[test]
    fn a_new_device_rebuilds_the_effects() {
        let mut renderer = TiltRenderer::new();
        for _ in 0..2 {
            let gpu = SharedGpuDevice::new_warp().expect("warp");
            let bitmap = red_card(&gpu, 1.0, 1.0);
            let frame = render(&gpu, &mut renderer, &bitmap, CORNERS[1], 1.0, 1.0);
            let (_, _, r, _) = frame.pixel_bgra(160, 100).expect("pixel");
            assert!(r > 240);
        }
    }

    fn gauge(label: &str, ratio: f32, value: &str, color: SemanticColor) -> UiNode {
        UiNode::RingGauge {
            label: label.to_string(),
            ratio,
            value_text: value.to_string(),
            color,
        }
    }

    /// 人工檢視用：`DESKKIT_TILT_PNG_DIR` 指定輸出資料夾時，以真實縮圖樣式的卡片畫出數個姿態。
    #[test]
    fn writes_pose_sheet_when_asked() {
        let Some(dir) = std::env::var_os("DESKKIT_TILT_PNG_DIR") else {
            return;
        };
        let gpu = SharedGpuDevice::new_warp().expect("warp");
        let scale = 2.0;
        // 與小工具庫的縮圖相同：以真正的卡片繪製管線產生，保留 16 DIP 陰影外擴邊，再縮成 62%
        let ui = UiNode::VStack {
            gap: 10.0,
            padding: 16.0,
            children: vec![
                UiNode::text("系統效能", 13.0, false),
                UiNode::HStack {
                    gap: 12.0,
                    padding: 0.0,
                    children: vec![
                        gauge("CPU", 0.42, "42%", SemanticColor::Accent),
                        gauge("RAM", 0.68, "68%", SemanticColor::Warning),
                    ],
                },
            ],
        };
        let mut poses = vec![CardPose::FLAT];
        poses.push(CardPose {
            nx: 0.0,
            ny: 0.0,
            lift: 1.0,
        });
        poses.extend(CORNERS);
        let mut renderer = TiltRenderer::new();
        for (name, theme, bg) in [
            ("light", ThemeMode::Light, 0.95_f32),
            ("dark", ThemeMode::Dark, 0.13),
        ] {
            let mut packet =
                RenderPacket::from_tree(340.0, 160.0, scale * 0.62, theme, (0, 0), &ui);
            packet.outset_dip = 16.0;
            let thumb = OffscreenRenderer::new(&gpu)
                .render_to_frame(&gpu, &packet, None)
                .expect("thumbnail");
            let bitmap = upload(&gpu, &thumb);
            let frame = capture(&gpu, (870.0, 330.0), scale, &mut |ctx| {
                // SAFETY: 位於 `capture` 的繪製區間內。
                unsafe {
                    ctx.Clear(Some(&D2D1_COLOR_F {
                        r: bg,
                        g: bg,
                        b: bg,
                        a: 1.0,
                    }));
                    for (i, pose) in poses.iter().enumerate() {
                        let col = [0.0, 285.0, 570.0][i % 3];
                        let top = if i < 3 { 40.0 } else { 195.0 };
                        let place = CardPlace {
                            card: D2D_RECT_F {
                                left: 40.0 + col,
                                top,
                                right: 40.0 + col + 210.8,
                                bottom: top + 99.2,
                            },
                            outset: 16.0 * 0.62,
                            radius: deskkit_common::CARD_CORNER_RADIUS_DIP * 0.62,
                        };
                        renderer
                            .draw(ctx, &bitmap, &place, *pose, 1.0)
                            .expect("draw");
                    }
                }
            });
            let path = std::path::Path::new(&dir).join(format!("tilt_{name}.png"));
            frame.save_png(&path).expect("save png");
        }
    }
    // ---- 實機的合成表面 ----

    /// 連續三格在同一個表面上繪製，回傳每一格的 `(Direct2D 裝置指標, 傾斜效果指標)`。
    fn device_per_frame(
        gpu: &SharedGpuDevice,
        begin: &dyn Fn() -> windows::core::Result<ID2D1DeviceContext>,
        end: &dyn Fn(),
    ) -> Vec<(usize, usize)> {
        let bitmap = red_card(gpu, 1.0, 1.0);
        let mut renderer = TiltRenderer::new();
        (0..3)
            .map(|_| {
                let ctx = begin().expect("begin draw");
                // SAFETY: 位於表面的 `BeginDraw`/`EndDraw` 之間，位圖屬於同一個裝置。
                let device = unsafe {
                    renderer
                        .draw(&ctx, &bitmap, &PLACE, CORNERS[0], 1.0)
                        .expect("draw");
                    ctx.GetDevice().expect("device").as_raw() as usize
                };
                drop(ctx);
                end();
                let fx = renderer.effects.as_ref().expect("effects");
                (device, fx.card_tilt.as_raw() as usize)
            })
            .collect()
    }

    /// 管理中心的主要路徑（`Windows.UI.Composition`，見 `composition_host`）：不需要視窗也能建立表面。
    #[test]
    fn effects_survive_frames_on_a_composition_drawing_surface() {
        use windows::Foundation::Size;
        use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
        use windows::UI::Composition::Compositor;
        use windows::Win32::Foundation::POINT;
        use windows::Win32::System::WinRT::Composition::{
            ICompositionDrawingSurfaceInterop, ICompositorInterop,
        };
        use windows::Win32::System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        };
        let gpu = SharedGpuDevice::new_warp().expect("warp");
        let options = DispatcherQueueOptions {
            dwSize: u32::try_from(std::mem::size_of::<DispatcherQueueOptions>()).expect("size"),
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_NONE,
        };
        // SAFETY: `options` 完整初始化；圖形裝置持有 `d2d_device` 的參考。
        let (_queue, graphics) = unsafe {
            let queue = CreateDispatcherQueueController(options).ok();
            let graphics = Compositor::new()
                .and_then(|c| c.cast::<ICompositorInterop>())
                .and_then(|c| c.CreateGraphicsDevice(&gpu.d2d_device));
            (queue, graphics)
        };
        let Ok(graphics) = graphics else {
            eprintln!("SKIPPED: system compositor unavailable");
            return;
        };
        let surface: ICompositionDrawingSurfaceInterop = graphics
            .CreateDrawingSurface(
                Size {
                    Width: 320.0,
                    Height: 200.0,
                },
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                DirectXAlphaMode::Premultiplied,
            )
            .and_then(|s| s.cast())
            .expect("surface");
        let mut offset = POINT::default();
        let offset = std::cell::RefCell::new(&mut offset);
        let frames = device_per_frame(
            &gpu,
            // SAFETY: 每次 `BeginDraw` 都由下面的 `EndDraw` 成對結束。
            &|| unsafe { surface.BeginDraw(None, &raw mut **offset.borrow_mut()) },
            // SAFETY: 同上。
            &|| unsafe { surface.EndDraw() }.expect("end draw"),
        );
        eprintln!("composition surface frames: {frames:x?}");
        assert!(frames.iter().all(|f| *f == frames[0]), "{frames:x?}");
        assert_eq!(frames[0].0, gpu.d2d_device.as_raw() as usize);
    }

    /// 後備路徑（`DirectComposition` 表面，見 `WidgetSurface`）。
    #[test]
    fn effects_survive_frames_on_a_directcomposition_surface() {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_ALPHA_MODE_PREMULTIPLIED;
        let Ok(gpu) = SharedGpuDevice::new() else {
            eprintln!("SKIPPED: no interactive GPU device");
            return;
        };
        // SAFETY: 表面只在這個測試內使用，沒有連到任何視窗。
        let surface = unsafe {
            gpu.dcomp_desktop()
                .expect("dcomp")
                .CreateSurface(
                    320,
                    200,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_ALPHA_MODE_PREMULTIPLIED,
                )
                .expect("surface")
        };
        let mut offset = POINT::default();
        let offset = std::cell::RefCell::new(&mut offset);
        let frames = device_per_frame(
            &gpu,
            // SAFETY: 每次 `BeginDraw` 都由下面的 `EndDraw` 成對結束。
            &|| unsafe { surface.BeginDraw(None, &raw mut **offset.borrow_mut()) },
            // SAFETY: 同上。
            &|| unsafe { surface.EndDraw() }.expect("end draw"),
        );
        eprintln!("directcomposition frames: {frames:x?}");
        assert!(frames.iter().all(|f| *f == frames[0]), "{frames:x?}");
    }

    // ---- 接到展示架 ----

    const SHELF_MANIFEST: &str = r#"
[widget]
id = "com.example.monitor"
name = "監測"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2", "medium_4x2"]
default_size = "small_2x2"
description = "電腦狀態"

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 60000

[[config]]
key = "mode"
label = "顯示內容"
type = "choice"
default = "cpu"
options = [{ value = "cpu", label = "處理器" }, { value = "memory", label = "記憶體" }]
"#;

    fn shelf_thumbnail(gpu: &SharedGpuDevice, label: &str, scale: f32) -> crate::ManagerThumbnail {
        let ui = UiNode::VStack {
            gap: 10.0,
            padding: 16.0,
            children: vec![
                UiNode::text(label, 13.0, false),
                gauge("使用率", 0.42, "42%", SemanticColor::Accent),
            ],
        };
        let (w, h) = WidgetSize::Medium4x2.dip_dimensions();
        let mut packet = RenderPacket::from_tree(w, h, scale, ThemeMode::Dark, (0, 0), &ui);
        packet.outset_dip = THUMB_OUTSET_DIP;
        let frame = OffscreenRenderer::new(gpu)
            .render_to_frame(gpu, &packet, None)
            .expect("thumbnail");
        crate::ManagerThumbnail {
            width_px: frame.width_px,
            height_px: frame.height_px,
            bgra_pixels: frame.bgra_pixels,
            image: None,
            outset_dip: THUMB_OUTSET_DIP,
            revision: 1,
            sample: false,
        }
    }

    /// 有兩種內容的展示架，縮圖都已就緒，進場動畫已結束。
    fn shelf(gpu: &SharedGpuDevice, content_scroll: f32) -> ManagerUiState {
        let manifest =
            deskkit_common::WidgetManifest::from_toml_str(SHELF_MANIFEST).expect("manifest");
        let mut input = super::super::tests::manager_input_stub();
        input.widgets = vec![super::super::ManagerWidgetEntry {
            instance_key: manifest.widget.id.clone(),
            instance_index: 1,
            manifest,
            source: deskkit_common::package::PackageSource::Bundled,
            enabled: true,
            selected_size: WidgetSize::Small2x2,
            config_values: std::collections::BTreeMap::default(),
            status_note: None,
            load_failed: false,
            safe_mode_paused: false,
            card_changed_settings: vec!["mode".to_string()],
            content_tag: String::new(),
            tone_override: None,
            category_id: "system".to_string(),
            font_override: None,
        }];
        let overlay = super::super::ManagerPreviewOverlay {
            thumbnails: ["cpu", "memory"]
                .into_iter()
                .map(|mode| crate::ManagerPreviewThumbnail {
                    widget_id: "com.example.monitor".to_string(),
                    size: WidgetSize::Medium4x2,
                    shown: WidgetLook::of_mode(Some(mode)),
                    result: Ok(shelf_thumbnail(gpu, mode, 1.2)),
                })
                .collect(),
            content_scroll,
            ..Default::default()
        };
        let mut ui =
            super::super::preview_ui_state(&input, &overlay, MANAGER_TAB_GALLERY, SHELF_SCALE);
        super::super::gallery_paint::fold_all(&mut ui);
        let mut now = Instant::now();
        while ui.step_animations(now) {
            now += ms(16);
        }
        ui
    }

    const SHELF_SCALE: f32 = 1.5;

    fn paint_shelf(gpu: &SharedGpuDevice, ui: &mut ManagerUiState) -> OffscreenFrame {
        let size = (ui.window_width_dip, ui.window_height_dip);
        capture(gpu, size, SHELF_SCALE, &mut |ctx| {
            // SAFETY: 位於 `capture` 的繪製區間內。
            unsafe { super::super::paint_manager_window(ctx, gpu, ui, false) }.expect("paint");
        })
    }

    fn card_hit(mode: &str) -> HitId {
        HitId::ShelfCard(0, WidgetLook::of_mode(Some(mode)), WidgetSize::Medium4x2)
    }

    fn card_id(mode: &str) -> ShelfCardId {
        (
            "com.example.monitor".to_string(),
            WidgetLook::of_mode(Some(mode)),
            WidgetSize::Medium4x2,
        )
    }

    fn zone(ui: &ManagerUiState, id: &HitId) -> D2D_RECT_F {
        ui.hits.iter().find(|z| z.id == *id).expect("hit zone").rect
    }

    /// 滑鼠移到卡片上 `(fx, fy)`（0–1）的位置，走與 `WM_MOUSEMOVE` 相同的命中與更新。
    fn point(ui: &mut ManagerUiState, mode: &str, (fx, fy): (f32, f32), now: Instant) -> bool {
        let r = zone(ui, &card_hit(mode));
        let at = (
            r.left + (r.right - r.left) * fx,
            r.top + (r.bottom - r.top) * fy,
        );
        let hit = ui.hit_at(at.0, at.1);
        assert_eq!(hit, Some(card_hit(mode)));
        ui.point_shelf_card(hit.as_ref(), at, now)
    }

    /// 計時器迴圈：回傳要求了幾格與最後的時間。
    fn run_timer(ui: &mut ManagerUiState, mut now: Instant) -> (u32, Instant) {
        let mut frames = 0;
        while ui.animating {
            now += ms(8);
            ui.step_animations(now);
            ui.recheck_card_hover(now);
            frames += 1;
            assert!(frames < 200, "timer never stops");
        }
        (frames, now)
    }

    #[test]
    fn shelf_requests_no_frames_once_the_tilt_has_settled() {
        let gpu = SharedGpuDevice::new_warp().expect("warp");
        let mut ui = shelf(&gpu, 0.0);
        paint_shelf(&gpu, &mut ui);
        assert!(!ui.animating, "at rest before the pointer arrives");
        let start = Instant::now();
        assert!(!point(&mut ui, "cpu", (0.9, 0.2), start));
        assert!(ui.animating, "the timer is asked for");
        let (frames, mut now) = run_timer(&mut ui, start);
        assert!((10..=50).contains(&frames), "{frames} frames of 8 ms");
        assert!(ui.shelf_tilt.deck.pose(&card_id("cpu")).nx > 0.7);

        // 靜止後：同位置的滑鼠訊息、每秒更新的重畫與重複檢查都不再要求任何一格
        let mut requests = 0;
        for _ in 0..100 {
            now += ms(50);
            requests += u32::from(point(&mut ui, "cpu", (0.9, 0.2), now));
            ui.recheck_card_hover(now);
            requests += u32::from(ui.animating);
        }
        assert_eq!(requests, 0);

        // 離開後放平，再次完全停止
        assert!(!ui.end_card_hover(now));
        let (frames, now) = run_timer(&mut ui, now);
        assert!((10..=50).contains(&frames), "{frames}");
        assert!(!ui.end_card_hover(now) && !ui.animating);
        assert_eq!(ui.shelf_tilt.deck.active_cards(), 0);
    }

    #[test]
    fn a_new_picture_during_hover_neither_restarts_nor_jerks_the_tilt() {
        let gpu = SharedGpuDevice::new_warp().expect("warp");
        let mut ui = shelf(&gpu, 0.0);
        paint_shelf(&gpu, &mut ui);
        let start = Instant::now();
        point(&mut ui, "cpu", (1.0, 1.0), start);
        ui.step_animations(start + ms(60));
        let before = ui.shelf_tilt.deck.pose(&card_id("cpu"));
        assert!(before.nx > 0.1 && before.nx < 0.9, "mid-flight: {before:?}");

        let key = super::super::gallery_paint::thumb_key(
            &ui,
            0,
            WidgetSize::Medium4x2,
            &WidgetLook::of_mode(Some("cpu")),
        )
        .expect("key");
        let fresh = Ok(shelf_thumbnail(&gpu, "更新", 1.2));
        ui.store_thumbnail(&key, super::super::gallery_runtime::thumb_state_from(fresh));
        paint_shelf(&gpu, &mut ui);
        ui.recheck_card_hover(start + ms(60));
        assert_eq!(ui.shelf_tilt.deck.pose(&card_id("cpu")), before);

        // 與沒有更新時走同一條軌跡、在同一個時限內靜止
        let mut reference = CardTiltDeck::new();
        reference.pointer_moved(
            &1,
            PLACE,
            (PLACE.card.right, PLACE.card.bottom),
            false,
            start,
        );
        reference.advance(start + ms(60));
        for t in [100, 200, 300, 400] {
            ui.step_animations(start + ms(t));
            reference.advance(start + ms(t));
            let (a, b) = (ui.shelf_tilt.deck.pose(&card_id("cpu")), reference.pose(&1));
            assert!(near(a.nx, b.nx) && near(a.ny, b.ny) && near(a.lift, b.lift));
        }
        assert!(!ui.animating);
    }

    #[test]
    fn labels_and_hit_zones_stay_flat_and_the_hovered_card_is_drawn_last() {
        let gpu = SharedGpuDevice::new_warp().expect("warp");
        let mut ui = shelf(&gpu, 0.0);
        let flat_frame = paint_shelf(&gpu, &mut ui);
        let flat_hits: Vec<(HitId, D2D_RECT_F)> =
            ui.hits.iter().map(|z| (z.id.clone(), z.rect)).collect();
        let start = Instant::now();
        // 第一張卡片：依原順序會被後面的鄰居蓋住
        point(&mut ui, "cpu", (1.0, 0.0), start);
        run_timer(&mut ui, start);
        let deck = &ui.shelf_tilt.deck;
        assert!(deck.paint_layer(&card_id("cpu")) > deck.paint_layer(&card_id("memory")));
        let tilted = paint_shelf(&gpu, &mut ui);
        let hits: Vec<(HitId, D2D_RECT_F)> =
            ui.hits.iter().map(|z| (z.id.clone(), z.rect)).collect();
        assert_eq!(hits, flat_hits, "same zones in the same (keyboard) order");
        assert_ne!(tilted.bgra_pixels, flat_frame.bgra_pixels);
        // 「加入」畫在卡片與投影之上：半透明底色只容許透出少許投影
        let add = zone(
            &ui,
            &HitId::ShelfAdd(0, WidgetLook::of_mode(Some("cpu")), WidgetSize::Medium4x2),
        );
        let (cx, cy) = (
            px(f32::midpoint(add.left, add.right) * SHELF_SCALE),
            px(f32::midpoint(add.top, add.bottom) * SHELF_SCALE),
        );
        for x in cx - 30..cx + 30 {
            for y in cy - 10..cy + 10 {
                let (a, b) = (
                    tilted.pixel_bgra(x, y).expect("pixel"),
                    flat_frame.pixel_bgra(x, y).expect("pixel"),
                );
                assert!(a.2.abs_diff(b.2) < 40, "{x},{y}: {a:?} vs {b:?}");
            }
        }
    }

    #[test]
    fn a_tilted_card_is_clipped_at_the_shelf_viewport() {
        let gpu = SharedGpuDevice::new_warp().expect("warp");
        let mut ui = shelf(&gpu, 0.0);
        paint_shelf(&gpu, &mut ui);
        let card = zone(&ui, &card_hit("cpu"));
        // 捲到卡片只露出下半部
        let scroll = f32::midpoint(card.top, card.bottom) - ui.list_clip_top;
        let mut ui = shelf(&gpu, scroll);
        let flat = paint_shelf(&gpu, &mut ui);
        let card = zone(&ui, &card_hit("cpu"));
        assert!(card.top < ui.list_clip_top && card.bottom > ui.list_clip_top);
        let start = Instant::now();
        point(&mut ui, "cpu", (0.0, 0.95), start);
        run_timer(&mut ui, start);
        let tilted = paint_shelf(&gpu, &mut ui);
        assert_ne!(tilted.bgra_pixels, flat.bgra_pixels);
        let row = tilted.width_px as usize * 4;
        let above = row * px((ui.list_clip_top - 1.0) * SHELF_SCALE) as usize;
        assert!(tilted.bgra_pixels[..above] == flat.bgra_pixels[..above]);
    }

    #[test]
    fn hover_ends_when_the_window_page_or_layout_moves_away() {
        let gpu = SharedGpuDevice::new_warp().expect("warp");
        let mut ui = shelf(&gpu, 0.0);
        let mut now = Instant::now();
        let mut hover = |ui: &mut ManagerUiState| {
            paint_shelf(&gpu, ui);
            now += Duration::from_secs(1);
            point(ui, "cpu", (0.9, 0.9), now);
            now = run_timer(ui, now).1;
            assert!(!ui.shelf_tilt.deck.pose(&card_id("cpu")).is_flat());
            now
        };
        // 視窗離開前景：放平；在背景時滑過也不再傾斜
        let t = hover(&mut ui);
        ui.window_active = false;
        ui.recheck_card_hover(t);
        assert!(ui.animating);
        run_timer(&mut ui, t);
        assert_eq!(ui.shelf_tilt.deck.active_cards(), 0);
        assert!(!point(&mut ui, "cpu", (0.5, 0.5), t + ms(500)) && !ui.animating);
        ui.window_active = true;

        // 按下卡片：放平，按下的底色才會與卡片重合
        let t = hover(&mut ui);
        assert!(ui.press.press(Some(card_hit("cpu"))));
        ui.recheck_card_hover(t);
        run_timer(&mut ui, t);
        assert_eq!(ui.shelf_tilt.deck.active_cards(), 0);
        let _ = ui.press.cancel();

        // 內容捲走：游標底下已經不是這張卡片
        let t = hover(&mut ui);
        for z in &mut ui.hits {
            z.rect.top -= 400.0;
            z.rect.bottom -= 400.0;
        }
        ui.recheck_card_hover(t);
        run_timer(&mut ui, t);
        assert_eq!(ui.shelf_tilt.deck.active_cards(), 0);

        // 換分頁：立即清除並釋放效果
        let t = hover(&mut ui);
        paint_shelf(&gpu, &mut ui);
        assert!(ui.shelf_tilt.renderer.holds_effects());
        ui.active_tab = super::super::MANAGER_TAB_APPEARANCE;
        ui.recheck_card_hover(t);
        assert!(!ui.shelf_tilt.renderer.holds_effects() && !ui.animating);
        assert_eq!(ui.shelf_tilt.deck.active_cards(), 0);
    }

    #[test]
    fn high_contrast_border_on_the_shelf_needs_single_repaints_only() {
        let gpu = SharedGpuDevice::new_warp().expect("warp");
        let mut ui = shelf(&gpu, 0.0);
        ui.theme = ThemeMode::HighContrast;
        paint_shelf(&gpu, &mut ui);
        let now = Instant::now();
        assert!(point(&mut ui, "cpu", (0.9, 0.9), now), "one repaint");
        assert!(!ui.animating);
        assert!(
            !point(&mut ui, "cpu", (0.2, 0.2), now),
            "none within the card"
        );
        // 視窗離開前景時外框已經畫在畫面上：再要剛好一格把它擦掉
        ui.window_active = false;
        ui.recheck_card_hover(now);
        assert_eq!(run_timer(&mut ui, now).0, 1);
        assert!(!ui.shelf_tilt.deck.emphasized(&card_id("cpu")));
    }

    /// 人工檢視用（同 [`writes_pose_sheet_when_asked`]）：整個管理中心視窗。
    #[test]
    fn writes_shelf_when_asked() {
        let Some(dir) = std::env::var_os("DESKKIT_TILT_PNG_DIR") else {
            return;
        };
        let gpu = SharedGpuDevice::new_warp().expect("warp");
        for (name, mode, at, high_contrast) in [
            ("right", "cpu", (1.0, 0.0), false),
            ("left", "memory", (0.0, 1.0), false),
            ("contrast", "cpu", (1.0, 0.0), true),
        ] {
            let mut ui = shelf(&gpu, 0.0);
            if high_contrast {
                ui.theme = ThemeMode::HighContrast;
            }
            paint_shelf(&gpu, &mut ui);
            let now = Instant::now();
            point(&mut ui, mode, at, now);
            ui.hovered = Some(card_hit(mode));
            run_timer(&mut ui, now);
            let frame = paint_shelf(&gpu, &mut ui);
            let path = std::path::Path::new(&dir).join(format!("shelf_{name}.png"));
            frame.save_png(&path).expect("save png");
        }
    }
}
