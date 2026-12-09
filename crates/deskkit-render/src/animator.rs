//! 小工具按需微動畫狀態機（Apple 風格解析臨界阻尼彈簧物理、卡片淡入與按鈕懸停回饋）。
//!
//! 設計準則：
//! - 採用解析式二階臨界阻尼彈簧（Critically-Damped Spring），兼顧無過衝絲滑手感與任意 `dt` 數值穩定性
//! - 僅於數值變動或進場淡入期間驅動短暫高幀率重繪，收斂後立即回報 `is_animating() == false`
//! - 靜止時 0% 額外 CPU 與 0 FPS 重繪，確保嚴格滿足 `< 0.3%` 待機 CPU SLA。

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::time::Instant;

use deskkit_common::{FlatNodeKind, FlatUiNode};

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

/// 單一小工具視窗之微動畫控制器（平滑儀表、進度條、卡片淡入與按鈕懸停）。
#[derive(Debug, Clone)]
pub struct WidgetAnimator {
    ratios: HashMap<u32, SmoothScalar>,
    entrance: SmoothScalar,
    hovered_action: Option<String>,
    last_tick: Instant,
    active: bool,
}

impl Default for WidgetAnimator {
    fn default() -> Self {
        Self::new_with_entrance(true)
    }
}

impl WidgetAnimator {
    /// 建立微動畫控制器；`fade_in` 為 `true` 時啟用卡片平滑淡入效果。
    #[must_use]
    pub fn new_with_entrance(fade_in: bool) -> Self {
        let mut entrance = SmoothScalar::new(if fade_in { 0.0 } else { 1.0 });
        entrance.set_target(1.0);
        Self {
            ratios: HashMap::with_capacity(8),
            entrance,
            hovered_action: None,
            last_tick: Instant::now(),
            active: fade_in,
        }
    }

    /// 取得目前卡片整體進場透明度 (`0.0..=1.0`)。
    #[must_use]
    pub const fn opacity(&self) -> f32 {
        self.entrance.current
    }

    /// 立即將卡片進場透明度定格至 `1.0`（用於管理中心即時同步，避免模態視窗開啟期間卡片停留在淡入半透明狀態）。
    pub fn snap_to_full_opacity(&mut self) {
        self.entrance = SmoothScalar::new(1.0);
        self.last_tick = Instant::now();
    }

    /// 取得目前滑鼠懸停的按鈕 `action_id`。
    #[must_use]
    pub fn hovered_action(&self) -> Option<&str> {
        self.hovered_action.as_deref()
    }

    /// 更新懸停按鈕狀態；若狀態改變則回傳 `true` 觸發單次按需重繪。
    pub fn set_hovered_action(&mut self, action: Option<&str>) -> bool {
        let changed = self.hovered_action.as_deref() != action;
        if changed {
            self.hovered_action = action.map(ToOwned::to_owned);
        }
        changed
    }

    /// 根據最新一幀的 [`FlatUiNode`] 更新所有儀表與進度條的目標比例，並同步推進動畫一步。
    ///
    /// 回傳套用目前平滑動畫數值後的節點複本供渲染器繪製。
    #[must_use]
    pub fn apply_to_nodes(&mut self, nodes: &[FlatUiNode], now: Instant) -> Vec<FlatUiNode> {
        let dt = now
            .saturating_duration_since(self.last_tick)
            .as_secs_f32()
            .clamp(0.001, 0.05);
        self.last_tick = now;

        let mut still_animating = self.entrance.advance(dt, 18.0);
        let mut out = nodes.to_vec();

        for node in &mut out {
            match &mut node.kind {
                FlatNodeKind::RingGauge { ratio, .. }
                | FlatNodeKind::ArcGauge { ratio, .. }
                | FlatNodeKind::ProgressBar { ratio, .. } => {
                    let target = ratio.clamp(0.0, 1.0);
                    let entry = self
                        .ratios
                        .entry(node.id)
                        .or_insert_with(|| SmoothScalar::new(target));
                    entry.set_target(target);
                    if entry.advance(dt, 20.0) {
                        still_animating = true;
                    }
                    *ratio = entry.current.clamp(0.0, 1.0);
                }
                _ => {}
            }
        }

        self.active = still_animating;
        out
    }

    /// 回傳目前是否仍有尚未收斂的微動畫（收斂後為 `false`，宿主應立即停止高頻計時器）。
    #[must_use]
    pub const fn is_animating(&self) -> bool {
        self.active
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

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
        for _ in 0..45 {
            t += Duration::from_millis(16);
            let _ = anim.apply_to_nodes(&[sample_ring(1, 0.9)], t);
        }
        assert!(!anim.is_animating());
    }

    #[test]
    fn entrance_fades_in_to_full_opacity() {
        let mut t = Instant::now();
        let mut anim = WidgetAnimator::new_with_entrance(true);
        assert!(anim.opacity() < 0.1);
        for _ in 0..50 {
            t += Duration::from_millis(16);
            let _ = anim.apply_to_nodes(&[], t);
        }
        assert!((anim.opacity() - 1.0).abs() < 0.001);
        assert!(!anim.is_animating());
    }
}
