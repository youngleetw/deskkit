//! 小工具色調控制項的純邏輯模型（無 Win32 / Direct2D 依賴、`#![forbid(unsafe_code)]`）。
//!
//! 包含目標識別、滑桿數值換算（比例、鍵盤步進、UIA `RangeValue`）、色調摘要與排版幾何常數。

#![forbid(unsafe_code)]

use deskkit_common::tone::BorderStrength;
use deskkit_common::{
    DEFAULT_GLASS_PCT, DEFAULT_TINT_SATURATION_PCT, FROSTED_GLASS_PCT, TINT_SWATCHES,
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

/// 色調控制項種類（玻璃與邊框以圖磚控制呈現，但共用滑桿的命中、鍵盤與 UIA 數值流程）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToneSliderKind {
    /// 色相角（0°..=360°）
    Hue,
    /// 著色強度（0%..=100%）
    Strength,
    /// 玻璃：透明、毛玻璃、不透明（離散選項）
    Glass,
    /// 玻璃的細調（0 全透明..=100 不透明）
    Opacity,
    /// 邊框強度（離散選項）
    Border,
    /// 強調色來源：跟隨主題或自訂（離散選項）
    AccentSource,
    /// 自訂強調色的色相（1°..=360°；只在來源為自訂時顯示）
    Accent,
}

/// 玻璃的三個選項：名稱與選了之後的刻度。
pub const GLASS_CHOICES: [(&str, u8); 3] =
    [("透明", 0), ("毛玻璃", DEFAULT_GLASS_PCT), ("不透明", 100)];

/// 目前的刻度屬於哪個選項：桌布還看得出銳利細節的是透明，過了預設濃度一半以上的是不透明。
#[must_use]
pub const fn glass_choice(tone: WidgetToneConfig) -> u8 {
    if tone.glass_pct < FROSTED_GLASS_PCT {
        0
    } else if tone.glass_pct <= u8::midpoint(DEFAULT_GLASS_PCT, 100) {
        1
    } else {
        2
    }
}

/// 選第 `index` 個玻璃；已在同一類時保留細調過的值。
fn with_glass_choice(tone: WidgetToneConfig, index: usize) -> WidgetToneConfig {
    if index == usize::from(glass_choice(tone)) {
        return tone;
    }
    WidgetToneConfig {
        glass_pct: GLASS_CHOICES[index.min(GLASS_CHOICES.len() - 1)].1,
        ..tone
    }
}

/// 由軌道比例取得離散選項索引（每個選項等寬）。
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn index_from_ratio(ratio: f32, count: usize) -> usize {
    ((ratio.clamp(0.0, 1.0) * count as f32) as usize).min(count.saturating_sub(1))
}

/// 依數值（四捨五入後的索引）取得選項，超出範圍時收斂至端點。
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn option_at<T: Copy>(all: &[T], value: f64, fallback: T) -> T {
    let last = all.len().saturating_sub(1);
    let idx = value.clamp(0.0, last as f64).round() as usize;
    all.get(idx).copied().unwrap_or(fallback)
}

/// 強調色來源的分段標籤。
pub const ACCENT_SOURCE_LABELS: [&str; 2] = ["跟隨主題", "自訂"];

/// 自訂強調色的色相；最小為 1°，拖到最左端也不會離開自訂狀態。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn accent_from_degrees(deg: f64) -> u16 {
    deg.clamp(1.0, 360.0).round() as u16
}

/// 切換強調色來源：改為自訂時以目前的著色色相為起點，已是自訂則保留原色相。
fn with_accent_source(tone: WidgetToneConfig, custom: bool) -> WidgetToneConfig {
    WidgetToneConfig {
        accent_hue_deg: custom.then(|| tone.accent_hue_deg.unwrap_or(tone.hue_deg.max(1))),
        ..tone
    }
}

impl ToneSliderKind {
    /// 顯示名稱。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Hue => "色相",
            Self::Strength => "著色強度",
            Self::Glass => "玻璃",
            Self::Opacity => "不透明度",
            Self::Border => "邊框",
            Self::AccentSource => "卡片強調色",
            Self::Accent => "自訂強調色",
        }
    }

    /// 供無障礙鍵值使用的穩定識別碼。
    #[must_use]
    pub const fn key_suffix(self) -> &'static str {
        match self {
            Self::Hue => "hue",
            Self::Strength => "strength",
            Self::Opacity => "opacity",
            Self::Glass => "glass",
            Self::Border => "border",
            Self::AccentSource => "accent-source",
            Self::Accent => "accent",
        }
    }

    /// 取得目前數值於 `0.0..=1.0` 軌道上的比例。
    #[must_use]
    pub fn normalized(self, tone: WidgetToneConfig) -> f32 {
        let s = tone.sanitized();
        match self {
            Self::Hue => f32::from(s.hue_deg) / 360.0,
            Self::Strength => f32::from(s.strength_pct) / 100.0,
            Self::Opacity => f32::from(s.glass_pct) / 100.0,
            Self::Glass => (f32::from(glass_choice(s)) + 0.5) / 3.0,
            #[allow(clippy::cast_precision_loss)]
            Self::Border => (f32::from(s.border.index()) + 0.5) / BorderStrength::ALL.len() as f32,
            Self::AccentSource => {
                if s.accent_hue_deg.is_some() {
                    0.75
                } else {
                    0.25
                }
            }
            Self::Accent => f32::from(s.accent_hue_deg.unwrap_or(0)) / 360.0,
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
            Self::Opacity => format!("{}%", s.glass_pct),
            Self::Glass => GLASS_CHOICES[usize::from(glass_choice(s))].0.to_string(),
            Self::Border => s.border.label().to_string(),
            Self::AccentSource => {
                ACCENT_SOURCE_LABELS[usize::from(s.accent_hue_deg.is_some())].to_string()
            }
            Self::Accent => s
                .accent_hue_deg
                .map_or_else(String::new, |h| format!("{h}°")),
        }
    }

    /// 供 UIA `RangeValuePattern` 使用的 `(value, min, max, small_step, large_step)`。
    #[must_use]
    pub fn range_bounds(self, tone: WidgetToneConfig) -> (f64, f64, f64, f64, f64) {
        let s = tone.sanitized();
        match self {
            Self::Hue => (f64::from(s.hue_deg), 0.0, 360.0, 5.0, 15.0),
            Self::Strength => (f64::from(s.strength_pct), 0.0, 100.0, 5.0, 15.0),
            Self::Opacity => (f64::from(s.glass_pct), 0.0, 100.0, 5.0, 15.0),
            Self::Glass => (f64::from(glass_choice(s)), 0.0, 2.0, 1.0, 1.0),
            Self::Border => (f64::from(s.border.index()), 0.0, 2.0, 1.0, 1.0),
            Self::AccentSource => (
                f64::from(u8::from(s.accent_hue_deg.is_some())),
                0.0,
                1.0,
                1.0,
                1.0,
            ),
            Self::Accent => (
                f64::from(s.accent_hue_deg.unwrap_or(1)),
                1.0,
                360.0,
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
                next.glass_pct = value.clamp(0.0, 100.0).round() as u8;
            }
            Self::Glass => next = with_glass_choice(next, value.clamp(0.0, 2.0).round() as usize),
            Self::Border => next.border = option_at(&BorderStrength::ALL, value, next.border),
            Self::AccentSource => next = with_accent_source(next, value >= 0.5),
            Self::Accent => next.accent_hue_deg = Some(accent_from_degrees(value)),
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
            next.glass_pct = (r * 100.0).round() as u8;
        }
        ToneSliderKind::Glass => {
            next = with_glass_choice(next, index_from_ratio(r, GLASS_CHOICES.len()));
        }
        ToneSliderKind::Border => {
            next.border = BorderStrength::ALL[index_from_ratio(r, BorderStrength::ALL.len())];
        }
        ToneSliderKind::AccentSource => next = with_accent_source(next, r >= 0.5),
        ToneSliderKind::Accent => {
            next.accent_hue_deg = Some(accent_from_degrees(f64::from(r) * 360.0));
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
            let v = (i32::from(next.glass_pct) + delta).clamp(0, 100);
            next.glass_pct = u8::try_from(v).unwrap_or(DEFAULT_GLASS_PCT);
        }
        // 離散選項：不論步距大小一次只移動一格
        ToneSliderKind::Glass => {
            let v = (i32::from(glass_choice(next)) + delta.signum()).clamp(0, 2);
            next = with_glass_choice(next, usize::try_from(v).unwrap_or(0));
        }
        ToneSliderKind::Border => {
            let v = i32::from(next.border.index()) + delta.signum();
            next.border = option_at(&BorderStrength::ALL, f64::from(v), next.border);
        }
        ToneSliderKind::AccentSource => next = with_accent_source(next, delta > 0),
        ToneSliderKind::Accent => {
            let v = i32::from(next.accent_hue_deg.unwrap_or(0)) + delta;
            next.accent_hue_deg = Some(accent_from_degrees(f64::from(v)));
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
    let mut parts = Vec::new();
    if s.enabled && s.strength_pct > 0 {
        let color_label = match s.matched_swatch() {
            Some(0) => "原色".to_string(),
            Some(idx) => TINT_SWATCHES
                .get(idx)
                .map_or_else(|| format!("色相 {}°", s.hue_deg), |sw| sw.name.to_string()),
            None => format!("自訂 {}°", s.hue_deg),
        };
        parts.push(format!("{color_label} · 強度 {}%", s.strength_pct));
    } else {
        parts.push("原色".to_string());
    }
    if s.glass_pct != DEFAULT_GLASS_PCT {
        let (name, preset) = GLASS_CHOICES[usize::from(glass_choice(s))];
        parts.push(if s.glass_pct == preset {
            name.to_string()
        } else {
            format!("{name} {}%", s.glass_pct)
        });
    }
    match s.border {
        BorderStrength::None => parts.push("無邊框".to_string()),
        BorderStrength::Hairline => parts.push("極細邊框".to_string()),
        BorderStrength::Standard => {}
    }
    if !s.shadow {
        parts.push("無陰影".to_string());
    }
    if let Some(h) = s.accent_hue_deg {
        parts.push(format!("強調色 {h}°"));
    }
    parts.join(" · ")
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
        assert_eq!(op_min.glass_pct, 0);
        let op_max = apply_slider_ratio(op_min, ToneSliderKind::Opacity, 1.0);
        assert_eq!(op_max.glass_pct, 100);
    }

    #[test]
    fn dragging_hue_from_disabled_preserves_user_strength_and_opacity() {
        let preserved = WidgetToneConfig {
            enabled: false,
            hue_deg: 211,
            saturation_pct: 90,
            strength_pct: 85,
            glass_pct: 64,
            frost_white: false,
            ..WidgetToneConfig::default()
        };
        let next = apply_slider_ratio(preserved, ToneSliderKind::Hue, 0.25);
        assert!(next.enabled);
        assert_eq!(next.hue_deg, 90);
        assert_eq!(next.strength_pct, 85);
        assert_eq!(next.glass_pct, 64);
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
        assert_eq!(t.glass_pct, 0);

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

    #[test]
    fn glass_border_and_accent_share_the_slider_input_paths() {
        let base = WidgetToneConfig::default();
        // 滑鼠：每個分段的中央都選到該分段
        for (i, (_, glass_pct)) in (0_u8..).zip(GLASS_CHOICES) {
            let want = WidgetToneConfig { glass_pct, ..base };
            let kind = ToneSliderKind::Glass;
            assert_eq!(glass_choice(want), i);
            assert_eq!(apply_slider_ratio(base, kind, kind.normalized(want)), want);
            assert_eq!(kind.apply_numeric_value(base, f64::from(i)), want);
        }
        // 細調過的值不會因為再點同一張圖磚而跑掉
        let tuned = WidgetToneConfig {
            glass_pct: 46,
            ..base
        };
        assert_eq!(apply_slider_ratio(tuned, ToneSliderKind::Glass, 0.5), tuned);
        for b in BorderStrength::ALL {
            let want = WidgetToneConfig { border: b, ..base };
            let kind = ToneSliderKind::Border;
            assert_eq!(apply_slider_ratio(base, kind, kind.normalized(want)), want);
            assert_eq!(kind.apply_numeric_value(base, f64::from(b.index())), want);
        }
        // 鍵盤：步距 5／15 對離散選項都只移動一格，端點不越界
        let one = step_slider(base, ToneSliderKind::Glass, 5);
        assert_eq!(one.glass_pct, 100);
        assert_eq!(step_slider(one, ToneSliderKind::Glass, -15), base);
        assert_eq!(step_slider(one, ToneSliderKind::Glass, 5), one);
        assert_eq!(step_slider(base, ToneSliderKind::Border, 5), base);
        // 強調色來源：滑鼠、方向鍵與 UIA 都能在「跟隨主題」與「自訂」之間來回
        let source = ToneSliderKind::AccentSource;
        for custom in [
            apply_slider_ratio(base, source, 0.75),
            step_slider(base, source, 5),
            source.apply_numeric_value(base, 1.0),
        ] {
            assert_eq!(custom.accent_hue_deg, Some(base.hue_deg));
            assert!(!custom.enabled, "不會順帶開啟卡面著色");
            assert_eq!(apply_slider_ratio(custom, source, 0.25), base);
            assert_eq!(step_slider(custom, source, -5), base);
            assert_eq!(source.apply_numeric_value(custom, 0.0), base);
            // 色相拖到最左端仍是自訂；重複點「自訂」不改色相
            let red = apply_slider_ratio(custom, ToneSliderKind::Accent, 0.0);
            assert_eq!(red.accent_hue_deg, Some(1));
            assert_eq!(apply_slider_ratio(red, source, 0.9), red);
        }
        assert_eq!(
            tone_summary_text(WidgetToneConfig {
                border: BorderStrength::None,
                shadow: false,
                ..one
            }),
            "原色 · 不透明 · 無邊框 · 無陰影"
        );
    }
}
