//! 小工具色調控制項的純邏輯模型（無 Win32 / Direct2D 依賴、`#![forbid(unsafe_code)]`）。
//!
//! 包含目標識別、滑桿數值換算（比例、鍵盤步進、UIA `RangeValue`）、色調摘要與排版幾何常數。

#![forbid(unsafe_code)]

use deskkit_common::{
    DEFAULT_CARD_OPACITY_PCT, DEFAULT_TINT_SATURATION_PCT, MIN_CARD_OPACITY_PCT, TINT_SWATCHES,
    WidgetToneConfig,
};

/// 色調設定目標（全域或單一小工具覆寫）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToneTarget {
    /// 套用於所有未個別覆寫的小工具
    Global,
    /// 單一小工具索引（`ui.widgets[idx]`）
    Widget(usize),
}

/// 色調滑桿種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToneSliderKind {
    /// 色相角（0°..=360°）
    Hue,
    /// 著色強度（0%..=100%）
    Strength,
    /// 卡片玻璃不透明度（18%..=100%）
    Opacity,
}

impl ToneSliderKind {
    /// 顯示名稱。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Hue => "色相",
            Self::Strength => "著色強度",
            Self::Opacity => "玻璃不透明度",
        }
    }

    /// 供無障礙鍵值使用的穩定識別碼。
    #[must_use]
    pub const fn key_suffix(self) -> &'static str {
        match self {
            Self::Hue => "hue",
            Self::Strength => "strength",
            Self::Opacity => "opacity",
        }
    }

    /// 取得目前數值於 `0.0..=1.0` 軌道上的比例。
    #[must_use]
    pub fn normalized(self, tone: WidgetToneConfig) -> f32 {
        let s = tone.sanitized();
        match self {
            Self::Hue => f32::from(s.hue_deg) / 360.0,
            Self::Strength => f32::from(s.strength_pct) / 100.0,
            Self::Opacity => {
                let span = f32::from(100 - MIN_CARD_OPACITY_PCT);
                (f32::from(s.opacity_pct.saturating_sub(MIN_CARD_OPACITY_PCT)) / span)
                    .clamp(0.0, 1.0)
            }
        }
    }

    /// 格式化右側等寬數值文字。
    #[must_use]
    pub fn format_value(self, tone: WidgetToneConfig) -> String {
        let s = tone.sanitized();
        match self {
            Self::Hue => {
                if !s.enabled || s.is_frost_white() || s.is_graphite() {
                    "—".to_string()
                } else {
                    format!("{}°", s.hue_deg)
                }
            }
            Self::Strength => format!("{}%", s.strength_pct),
            Self::Opacity => format!("{}%", s.opacity_pct),
        }
    }

    /// 供 UIA `RangeValuePattern` 使用的 `(value, min, max, small_step, large_step)`。
    #[must_use]
    pub fn range_bounds(self, tone: WidgetToneConfig) -> (f64, f64, f64, f64, f64) {
        let s = tone.sanitized();
        match self {
            Self::Hue => (f64::from(s.hue_deg), 0.0, 360.0, 5.0, 15.0),
            Self::Strength => (f64::from(s.strength_pct), 0.0, 100.0, 5.0, 15.0),
            Self::Opacity => (
                f64::from(s.opacity_pct),
                f64::from(MIN_CARD_OPACITY_PCT),
                100.0,
                5.0,
                15.0,
            ),
        }
    }

    /// 由 UIA `IRangeValueProvider::SetValue` 直接設定數值。
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn apply_numeric_value(self, tone: WidgetToneConfig, value: f64) -> WidgetToneConfig {
        let mut next = tone.sanitized();
        match self {
            Self::Hue => {
                next.hue_deg = value.clamp(0.0, 360.0).round() as u16;
                next.enabled = true;
                if next.is_frost_white() || next.is_graphite() {
                    next.frost_white = false;
                    next.saturation_pct = DEFAULT_TINT_SATURATION_PCT;
                }
            }
            Self::Strength => {
                let pct = value.clamp(0.0, 100.0).round() as u8;
                next.strength_pct = pct;
                if pct > 0 {
                    next.enabled = true;
                }
            }
            Self::Opacity => {
                let pct = value.clamp(f64::from(MIN_CARD_OPACITY_PCT), 100.0).round() as u8;
                next.opacity_pct = pct;
            }
        }
        next.sanitized()
    }
}

/// 精選色盤列高度（DIP）：4 DIP 網格的 12 倍（Quiet Glass §2 間距語彙）。
pub const SWATCH_ROW_H: f32 = 48.0;
/// 滑桿列高度（DIP）：4 DIP 網格的 10 倍。
pub const SLIDER_ROW_H: f32 = 40.0;
/// 即時質感預覽列高度（DIP）：4 DIP 網格的 16 倍。
pub const PREVIEW_ROW_H: f32 = 64.0;

/// 色盤圓點直徑（DIP）：4 DIP 網格的 5 倍。
pub const SWATCH_DIAMETER: f32 = 20.0;
/// 色盤中心距（DIP）：4 DIP 網格的 7 倍；12 顆總寬 `11×28 + 20 = 328`。
/// 相鄰 `CompactOutset` 焦點環外緣各外扩 `1.0 (gap) + 2.0 (ring)`＝3.0 DIP，
/// `28 − 20 − 6 = 2.0 > 0`，連續聚焦兩顆相鄰色盤時焦點環零重疊。
pub const SWATCH_PITCH: f32 = 28.0;

/// 依軌道上的水平比例 `0.0..=1.0` 更新 [`WidgetToneConfig`]。
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn apply_slider_ratio(
    tone: WidgetToneConfig,
    kind: ToneSliderKind,
    ratio: f32,
) -> WidgetToneConfig {
    let r = ratio.clamp(0.0, 1.0);
    let mut next = tone.sanitized();
    match kind {
        ToneSliderKind::Hue => {
            next.hue_deg = (r * 360.0).round() as u16;
            next.enabled = true;
            if next.is_frost_white() || next.is_graphite() {
                next.frost_white = false;
                next.saturation_pct = DEFAULT_TINT_SATURATION_PCT;
            }
        }
        ToneSliderKind::Strength => {
            let pct = (r * 100.0).round() as u8;
            next.strength_pct = pct;
            if pct > 0 {
                next.enabled = true;
            }
        }
        ToneSliderKind::Opacity => {
            let span = f32::from(100 - MIN_CARD_OPACITY_PCT);
            next.opacity_pct = MIN_CARD_OPACITY_PCT + (r * span).round() as u8;
        }
    }
    next.sanitized()
}

/// 以鍵盤方向鍵／PageUp／PageDown 調整滑桿數值（`delta` 為整數步距）。
#[must_use]
pub fn step_slider(tone: WidgetToneConfig, kind: ToneSliderKind, delta: i32) -> WidgetToneConfig {
    let mut next = tone.sanitized();
    match kind {
        ToneSliderKind::Hue => {
            let v = (i32::from(next.hue_deg) + delta).clamp(0, 360);
            next.hue_deg = u16::try_from(v).unwrap_or(0);
            next.enabled = true;
            if next.is_frost_white() || next.is_graphite() {
                next.frost_white = false;
                next.saturation_pct = DEFAULT_TINT_SATURATION_PCT;
            }
        }
        ToneSliderKind::Strength => {
            let v = (i32::from(next.strength_pct) + delta).clamp(0, 100);
            next.strength_pct = u8::try_from(v).unwrap_or(0);
            if next.strength_pct > 0 {
                next.enabled = true;
            }
        }
        ToneSliderKind::Opacity => {
            let v =
                (i32::from(next.opacity_pct) + delta).clamp(i32::from(MIN_CARD_OPACITY_PCT), 100);
            next.opacity_pct = u8::try_from(v).unwrap_or(DEFAULT_CARD_OPACITY_PCT);
        }
    }
    next.sanitized()
}

/// 取得目前色調的精簡繁中摘要（供預覽列、個別覆寫底列與無障礙使用）。
#[must_use]
pub fn tone_summary_text(tone: WidgetToneConfig) -> String {
    let s = tone.sanitized();
    if s.is_neutral() {
        return "目前維持外觀預設色調與不透明度".to_string();
    }
    let color_label = match s.matched_swatch() {
        Some(0) => "原色".to_string(),
        Some(idx) => TINT_SWATCHES
            .get(idx)
            .map_or_else(|| format!("色相 {}°", s.hue_deg), |sw| sw.name.to_string()),
        None => format!("自訂 {}°", s.hue_deg),
    };
    let opacity_text = if s.is_liquid_glass() {
        format!("動態全玻璃 {}%", s.opacity_pct)
    } else {
        format!("不透明度 {}%", s.opacity_pct)
    };
    if !s.enabled || s.strength_pct == 0 {
        format!("原色 · {opacity_text}")
    } else if s.opacity_pct == DEFAULT_CARD_OPACITY_PCT {
        format!("{color_label} · 強度 {}%", s.strength_pct)
    } else {
        format!("{color_label} · 強度 {}% · {opacity_text}", s.strength_pct)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_ratio_updates_hue_strength_and_opacity() {
        let base = WidgetToneConfig::default();
        let h = apply_slider_ratio(base, ToneSliderKind::Hue, 0.5);
        assert!(h.enabled);
        assert_eq!(h.hue_deg, 180);
        assert_eq!(h.strength_pct, base.strength_pct);

        let s0 = apply_slider_ratio(h, ToneSliderKind::Strength, 0.0);
        assert_eq!(s0.strength_pct, 0);
        assert!(s0.effective_strength().abs() < f32::EPSILON);

        let s75 = apply_slider_ratio(s0, ToneSliderKind::Strength, 0.75);
        assert!(s75.enabled);
        assert_eq!(s75.strength_pct, 75);

        let op_min = apply_slider_ratio(s75, ToneSliderKind::Opacity, 0.0);
        assert_eq!(op_min.opacity_pct, MIN_CARD_OPACITY_PCT);
        let op_max = apply_slider_ratio(op_min, ToneSliderKind::Opacity, 1.0);
        assert_eq!(op_max.opacity_pct, 100);
    }

    #[test]
    fn dragging_hue_from_disabled_preserves_user_strength_and_opacity() {
        let preserved = WidgetToneConfig {
            enabled: false,
            hue_deg: 211,
            saturation_pct: 90,
            strength_pct: 85,
            opacity_pct: 64,
            frost_white: false,
        };
        let next = apply_slider_ratio(preserved, ToneSliderKind::Hue, 0.25);
        assert!(next.enabled);
        assert_eq!(next.hue_deg, 90);
        assert_eq!(next.strength_pct, 85);
        assert_eq!(next.opacity_pct, 64);
        // 純白 → 原色 → 拖曳強度滑桿：維持純白，不誤變成石墨灰（P1-3）
        let frost_orig = WidgetToneConfig::default().with_swatch(1).with_swatch(0);
        let after_strength = apply_slider_ratio(frost_orig, ToneSliderKind::Strength, 0.7);
        assert!(after_strength.is_frost_white());
        assert!(!after_strength.is_graphite());
        assert_eq!(after_strength.strength_pct, 70);
    }

    #[test]
    fn keyboard_step_and_numeric_value_clamp_bounds() {
        let t = WidgetToneConfig::default();
        let t = step_slider(t, ToneSliderKind::Strength, 10);
        assert!(t.enabled);
        assert_eq!(
            t.strength_pct,
            WidgetToneConfig::default().strength_pct + 10
        );
        let t = step_slider(t, ToneSliderKind::Opacity, -200);
        assert_eq!(t.opacity_pct, MIN_CARD_OPACITY_PCT);

        let via_uia = ToneSliderKind::Hue.apply_numeric_value(WidgetToneConfig::default(), 280.0);
        assert!(via_uia.enabled);
        assert_eq!(via_uia.hue_deg, 280);
        assert_eq!(
            ToneSliderKind::Hue.range_bounds(via_uia),
            (280.0, 0.0, 360.0, 5.0, 15.0)
        );
    }

    #[test]
    fn swatch_pitch_clears_compact_focus_ring_without_overlap() {
        // 20 DIP 圓點 + 兩側 (1.0 gap + 2.0 ring) = 26.0 DIP，嚴格小於 28.0 DIP 中心距
        let outer_diameter = SWATCH_DIAMETER + 2.0 * (1.0 + 2.0);
        assert!(outer_diameter < SWATCH_PITCH);
    }
}
