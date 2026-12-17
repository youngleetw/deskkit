//! 桌面輕量提示的手勢（`FP-105`）：點擊、拖曳、甩動關閉與彈回。純資料運算，宿主
//! （`deskkit-app::desktop_toast`）每幀依它移動視窗與設定不透明度。
//!
//! - 往遠離卡片的方向 1:1 跟隨；往卡片方向與側向以橡皮筋抵抗（幾乎拖不動）。
//! - 放開時：沒有超過 [`TAP_SLOP`] 的按壓是點擊；往遠離卡片的方向拖了 [`DRAG_DISMISS`] 以上，或以
//!   [`FLING_VELOCITY`] 以上的速度甩出（至少 [`FLING_MIN_ALONG`]）即關閉，提示沿著同一方向「被丟出去」
//!   （[`fling`]）；其他情況以阻尼彈簧回到原位（[`spring_back`]，帶著放開時的速度）。

#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::time::Duration;

/// 在提示上按下後移動不到這個距離 (DIP) 就放開＝點擊。
pub const TAP_SLOP: f32 = 4.0;
/// 往遠離卡片的方向拖曳這個距離 (DIP) 以上再放開＝關閉提示。
pub const DRAG_DISMISS: f32 = 24.0;
/// 往遠離卡片方向的放開速度 (DIP/s) 達到這個值也關閉（甩出）。
pub const FLING_VELOCITY: f32 = 300.0;
/// 甩出時至少要往遠離卡片的方向移動這麼多 (DIP)（避免點擊時的抖動被當成甩出）。
pub const FLING_MIN_ALONG: f32 = 8.0;
/// 計算放開速度時只看最後這段時間的取樣。
pub const VELOCITY_WINDOW: Duration = Duration::from_millis(50);
/// 關閉時被丟出去的時間（ease-out）。
pub const FLING: Duration = Duration::from_millis(220);
/// 關閉時再往遠離卡片的方向移動的距離 (DIP)。
pub const FLING_DISTANCE: f32 = 32.0;
/// 彈回原位的時間（阻尼彈簧收斂到 2% 以內）。
pub const SPRING_SETTLE: Duration = Duration::from_millis(320);
/// 彈簧的阻尼比（略小於 1：幾乎沒有回彈）。
const SPRING_DAMPING: f32 = 0.85;
/// 往卡片方向或側向拖曳時橡皮筋的上限 (DIP)：幾乎拖不動，表示這個方向不會關閉。
const RUBBER_RESIST: f32 = 8.0;
/// 往遠離卡片的方向拖到這個距離 (DIP) 時淡到 [`DRAG_FADE_TO`]。
const FADE_DISTANCE: f32 = 48.0;
/// 拖到 [`FADE_DISTANCE`] 時的不透明度（提示「快要關閉」）。
const DRAG_FADE_TO: f32 = 0.5;
/// 彈回時採用的放開速度上限 (DIP/s)。
const SPRING_MAX_VELOCITY: f32 = 600.0;

/// 放開提示時的判斷（[`release_gesture`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastRelease {
    /// 幾乎沒有移動：點擊（點在「復原」上就復原，點在其他地方就關閉）
    Tap,
    /// 拖得夠遠或甩出：關閉
    Dismiss,
    /// 其他：彈回原位
    SpringBack,
}

/// `v` 在 `away` 方向上的分量。
fn along(v: (f32, f32), away: (f32, f32)) -> f32 {
    v.0.mul_add(away.0, v.1 * away.1)
}

/// 放開時的判斷（純函式）。`pointer` 為這次按壓游標的移動量 (DIP)，`moved` 為這次按壓是否曾超過
/// [`TAP_SLOP`]（超過過就不再是點擊，拖出去又拖回原處放開也一樣），`offset` 為放開時提示相對原位的
/// 位移（DIP，含按下前彈回途中的位移），`velocity` 為放開速度 (DIP/s)，`away` 為遠離卡片的單位向量。
#[must_use]
pub fn release_gesture(
    (pointer, moved): ((f32, f32), bool),
    offset: (f32, f32),
    velocity: (f32, f32),
    away: (f32, f32),
) -> ToastRelease {
    let along_travel = along(offset, away);
    if !moved && pointer.0.hypot(pointer.1) < TAP_SLOP {
        ToastRelease::Tap
    } else if along_travel >= DRAG_DISMISS
        || (along(velocity, away) >= FLING_VELOCITY && along_travel >= FLING_MIN_ALONG)
    {
        ToastRelease::Dismiss
    } else {
        ToastRelease::SpringBack
    }
}

/// 橡皮筋：位移 `x`（≥ 0）顯示成 `limit · (1 − 1 / (0.55·x / limit + 1))`（起初約 0.55 倍，越遠阻力越大）。
fn rubber(x: f32, limit: f32) -> f32 {
    let x = x.max(0.0);
    limit * (1.0 - 1.0 / (0.55 * x / limit + 1.0))
}

/// 拖曳中提示實際的位移（DIP，純函式）：往遠離卡片的方向 1:1 跟隨，往卡片方向與側向以橡皮筋抵抗；
/// 還沒超過 [`TAP_SLOP`] 時不動（點擊時不會晃一下）。
#[must_use]
pub fn rubber_band(drag: (f32, f32), away: (f32, f32)) -> (f32, f32) {
    if drag.0.hypot(drag.1) < TAP_SLOP {
        return (0.0, 0.0);
    }
    let a = along(drag, away);
    let side = (-away.1, away.0);
    let across = along(drag, side);
    let a = if a >= 0.0 {
        a
    } else {
        -rubber(-a, RUBBER_RESIST)
    };
    let c = rubber(across.abs(), RUBBER_RESIST).copysign(across);
    (a.mul_add(away.0, c * side.0), a.mul_add(away.1, c * side.1))
}

/// 拖曳中的不透明度倍率（純函式）：往遠離卡片的方向拖到 48 DIP 時淡到 0.5。
#[must_use]
pub fn drag_alpha(drag: (f32, f32), away: (f32, f32)) -> f32 {
    let t = (along(drag, away) / FADE_DISTANCE).clamp(0.0, 1.0);
    (DRAG_FADE_TO - 1.0).mul_add(t, 1.0)
}

/// 被丟出去途中的 (位移, 不透明度)（純函式，ease-out）：從放開時的位移 `from` 再往遠離卡片的方向
/// 移動 [`FLING_DISTANCE`]，不透明度從 `fade_from`（拖曳時的淡化）降到 0。
#[must_use]
pub fn fling(
    from: (f32, f32),
    away: (f32, f32),
    fade_from: f32,
    elapsed: Duration,
) -> ((f32, f32), f32) {
    let t = (elapsed.as_secs_f32() / FLING.as_secs_f32()).clamp(0.0, 1.0);
    let e = 1.0 - (1.0 - t).powi(3);
    let d = FLING_DISTANCE * e;
    (
        (away.0.mul_add(d, from.0), away.1.mul_add(d, from.1)),
        fade_from.clamp(0.0, 1.0) * (1.0 - e),
    )
}

/// 彈回原位途中的位移（純函式）：阻尼比 0.85、約 [`SPRING_SETTLE`] 收斂的阻尼彈簧，`from` 為放開時的
/// 位移、`velocity` 為放開速度 (DIP/s)。往原位的速度最多到「剛好不越過原位」（ζω·|位移|），往外的
/// 速度最多 600 DIP/s：快速甩回時不會衝過頭蓋到卡片上。超過 [`SPRING_SETTLE`] 時回到原位。
#[must_use]
pub fn spring_back(from: (f32, f32), velocity: (f32, f32), elapsed: Duration) -> (f32, f32) {
    if elapsed >= SPRING_SETTLE {
        return (0.0, 0.0);
    }
    let zeta = SPRING_DAMPING;
    // 收斂到 2% 約需 4 / (ζω)
    let omega = 4.0 / (zeta * SPRING_SETTLE.as_secs_f32());
    let omega_d = omega * zeta.mul_add(-zeta, 1.0).sqrt();
    let t = elapsed.as_secs_f32();
    let decay = (-zeta * omega * t).exp();
    let axis = |x0: f32, v0: f32| {
        let home = zeta * omega * x0.abs();
        let v0 = if x0 > 0.0 {
            v0.clamp(-home, SPRING_MAX_VELOCITY)
        } else if x0 < 0.0 {
            v0.clamp(-SPRING_MAX_VELOCITY, home)
        } else {
            v0.clamp(-SPRING_MAX_VELOCITY, SPRING_MAX_VELOCITY)
        };
        let b = zeta.mul_add(omega * x0, v0) / omega_d;
        decay * x0.mul_add((omega_d * t).cos(), b * (omega_d * t).sin())
    };
    (axis(from.0, velocity.0), axis(from.1, velocity.1))
}

/// 拖曳速度的取樣（每幀一筆，時間為按下後經過的時間）：放開速度以最後 [`VELOCITY_WINDOW`] 內最舊與
/// 最新的取樣計算。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VelocityTracker {
    samples: VecDeque<(Duration, (f32, f32))>,
}

impl VelocityTracker {
    /// 加入一筆取樣（`at` 為按下後經過的時間、`pos` 為游標移動量，DIP）。只保留最近 16 筆。
    pub fn push(&mut self, at: Duration, pos: (f32, f32)) {
        if self.samples.len() >= 16 {
            self.samples.pop_front();
        }
        self.samples.push_back((at, pos));
    }

    /// 目前的速度 (DIP/s)：最後 [`VELOCITY_WINDOW`] 內最舊與最新的取樣；時間窗內只有最新一筆時（幀很慢）
    /// 改用它前一筆。取樣不足時為 0。
    #[must_use]
    pub fn velocity(&self) -> (f32, f32) {
        let Some(&(t1, p1)) = self.samples.back() else {
            return (0.0, 0.0);
        };
        let last = self.samples.len() - 1;
        let first_inside = self
            .samples
            .iter()
            .position(|(t, _)| t1.saturating_sub(*t) <= VELOCITY_WINDOW)
            .unwrap_or(last);
        let start = if first_inside == last {
            last.saturating_sub(1)
        } else {
            first_inside
        };
        match self.samples.get(start) {
            Some(&(t0, p0)) if t1 > t0 => {
                let dt = t1.saturating_sub(t0).as_secs_f32();
                ((p1.0 - p0.0) / dt, (p1.1 - p0.1) / dt)
            }
            _ => (0.0, 0.0),
        }
    }

    /// 清除（新的按壓）。
    pub fn clear(&mut self) {
        self.samples.clear();
    }
}

/// 提示相對卡片的「遠離」方向（單位向量，純函式）：在卡片下方往下、上方往上、右側往右、左側往左。
/// 進場、退場的位移與拖曳關閉都用它（側邊放置時改為水平方向，`FP-122`）。矩形為 `(x, y, 寬, 高)`。
#[must_use]
pub const fn away_from_card(card: (i32, i32, i32, i32), body: (i32, i32, i32, i32)) -> (f32, f32) {
    let (cx, cy, cw, ch) = card;
    let (bx, by, bw, bh) = body;
    if by >= cy + ch {
        (0.0, 1.0)
    } else if by + bh <= cy {
        (0.0, -1.0)
    } else if bx >= cx + cw {
        (1.0, 0.0)
    } else if bx + bw <= cx {
        (-1.0, 0.0)
    } else {
        // 疊在卡片內側（工作區放不下）：往下
        (0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOWN: (f32, f32) = (0.0, 1.0);
    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn a_short_press_is_a_tap_and_a_long_drag_away_dismisses() {
        let still = (0.0, 0.0);
        let drag = |d: (f32, f32)| (d, true);
        assert_eq!(
            release_gesture(((1.0, 2.0), false), (0.0, 0.0), still, DOWN),
            ToastRelease::Tap
        );
        assert_eq!(
            release_gesture(drag((0.0, 24.0)), (0.0, 24.0), still, DOWN),
            ToastRelease::Dismiss
        );
        // 不夠遠、往卡片方向或側向：彈回
        for travel in [(0.0, 23.0), (0.0, -40.0), (40.0, 0.0)] {
            assert_eq!(
                release_gesture(drag(travel), travel, still, DOWN),
                ToastRelease::SpringBack
            );
        }
        // 提示在卡片右側：往右拖才關閉
        assert_eq!(
            release_gesture(drag((30.0, 0.0)), (30.0, 0.0), still, (1.0, 0.0)),
            ToastRelease::Dismiss
        );
        // 彈回途中按住（已在 20 DIP 處）再拖 6 DIP：以提示的位移判斷
        assert_eq!(
            release_gesture(drag((0.0, 6.0)), (0.0, 26.0), still, DOWN),
            ToastRelease::Dismiss
        );
        // 彈回途中點一下：仍是點擊
        assert_eq!(
            release_gesture(((0.0, 1.0), false), (0.0, 30.0), still, DOWN),
            ToastRelease::Tap
        );
    }

    #[test]
    fn a_press_that_once_moved_past_the_slop_is_never_a_tap() {
        // 拖出去又拖回原處放開：彈回，不是點擊（不會意外關閉或復原）
        assert_eq!(
            release_gesture(((0.5, 1.0), true), (0.0, 0.0), (0.0, 0.0), DOWN),
            ToastRelease::SpringBack
        );
    }

    #[test]
    fn a_quick_flick_away_dismisses_even_when_short() {
        let fast = (0.0, 320.0);
        let at = |y: f32| (((0.0, y), true), (0.0, y));
        let (p, o) = at(10.0);
        assert_eq!(release_gesture(p, o, fast, DOWN), ToastRelease::Dismiss);
        // 太短（< 8 DIP）、太慢或往卡片方向甩：彈回
        let (p, o) = at(7.0);
        assert_eq!(release_gesture(p, o, fast, DOWN), ToastRelease::SpringBack);
        let (p, o) = at(10.0);
        assert_eq!(
            release_gesture(p, o, (0.0, 290.0), DOWN),
            ToastRelease::SpringBack
        );
        assert_eq!(
            release_gesture(p, o, (0.0, -900.0), DOWN),
            ToastRelease::SpringBack
        );
    }

    #[test]
    fn dragging_away_tracks_one_to_one_and_resists_toward_the_card() {
        assert_eq!(rubber_band((0.0, 3.0), DOWN), (0.0, 0.0), "點擊不晃動");
        assert_eq!(rubber_band((0.0, 24.0), DOWN), (0.0, 24.0));
        assert_eq!(rubber_band((0.0, 400.0), DOWN), (0.0, 400.0));
        let (_, back) = rubber_band((0.0, -100.0), DOWN);
        assert!((-8.0..0.0).contains(&back), "往卡片方向幾乎拖不動：{back}");
        let (side, along) = rubber_band((100.0, 30.0), DOWN);
        assert!(side > 0.0 && side < 8.0, "側向幾乎拖不動：{side}");
        assert!((along - 30.0).abs() < 1e-4);
        // 淡出提示快要關閉：48 DIP 時 0.5
        assert!((drag_alpha((0.0, 0.0), DOWN) - 1.0).abs() < 1e-6);
        assert!((drag_alpha((0.0, 24.0), DOWN) - 0.75).abs() < 1e-6);
        assert!((drag_alpha((0.0, 96.0), DOWN) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn a_dismissed_toast_is_thrown_away_and_fades_from_the_drag_fade() {
        let from = (0.0, 30.0);
        assert_eq!(fling(from, DOWN, 0.7, Duration::ZERO), (from, 0.7));
        let ((_, mid), alpha) = fling(from, DOWN, 0.7, MS(110));
        assert!(mid > 30.0 + 16.0, "ease-out：前半段走超過一半：{mid}");
        assert!(alpha > 0.0 && alpha < 0.35);
        let ((x, end), alpha) = fling(from, DOWN, 0.7, FLING);
        assert!(x.abs() < 1e-6 && (end - (30.0 + FLING_DISTANCE)).abs() < 1e-4);
        assert!(alpha.abs() < 1e-6);
    }

    #[test]
    fn the_spring_returns_home_carrying_the_release_velocity() {
        let from = (0.0, 12.0);
        assert_eq!(spring_back(from, (0.0, 0.0), Duration::ZERO), from);
        let (_, half) = spring_back(from, (0.0, 0.0), MS(120));
        assert!(half.abs() < 6.0, "{half}");
        // 幾乎沒有回彈（阻尼比 0.85）
        for ms in (0..320).step_by(10) {
            let (_, y) = spring_back(from, (0.0, 0.0), MS(ms));
            assert!(y > -0.5, "{ms} ms: {y}");
        }
        assert_eq!(spring_back(from, (0.0, 0.0), SPRING_SETTLE), (0.0, 0.0));
        // 放開時還往外移動：先繼續往外一點再回來
        let (_, early) = spring_back(from, (0.0, 200.0), MS(16));
        assert!(early > 12.0, "{early}");
        // 快速甩回卡片方向：很快回來，但不衝過頭蓋到卡片上
        for ms in (0..320).step_by(5) {
            let (_, y) = spring_back(from, (0.0, -5000.0), MS(ms));
            assert!(y > -0.5, "{ms} ms: {y}");
        }
        let (_, quick) = spring_back(from, (0.0, -5000.0), MS(60));
        let (_, slow) = spring_back(from, (0.0, 0.0), MS(60));
        assert!(quick < slow, "帶著往回的速度回得更快：{quick} vs {slow}");
    }

    #[test]
    fn velocity_uses_the_last_fifty_milliseconds() {
        let mut v = VelocityTracker::default();
        assert_eq!(v.velocity(), (0.0, 0.0));
        // 前面慢慢拖，最後 50 ms 快速往下
        for (ms, y) in [
            (0, 0.0),
            (100, 2.0),
            (200, 4.0),
            (216, 8.0),
            (232, 14.0),
            (248, 20.0),
        ] {
            v.push(MS(ms), (0.0, y));
        }
        let (_, vy) = v.velocity();
        assert!(vy > 300.0, "{vy}");
        // 停住一下再放開（宿主把放開的位置也記一筆）：速度為 0，不會被當成甩出
        v.push(MS(600), (0.0, 20.0));
        assert_eq!(v.velocity(), (0.0, 0.0));
        v.clear();
        assert_eq!(v.velocity(), (0.0, 0.0));
    }

    #[test]
    fn the_away_direction_follows_the_placement() {
        let card = (100, 100, 200, 200);
        assert_eq!(away_from_card(card, (120, 315, 100, 50)), (0.0, 1.0));
        assert_eq!(away_from_card(card, (120, 35, 100, 50)), (0.0, -1.0));
        assert_eq!(away_from_card(card, (315, 150, 100, 50)), (1.0, 0.0));
        assert_eq!(away_from_card(card, (-15, 150, 100, 50)), (-1.0, 0.0));
    }
}
