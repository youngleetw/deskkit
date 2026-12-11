//! macOS Sonoma / Sequoia 風格淺色 / 深色 / 桌布取色（Tinted）/ 高對比無障礙（HighContrast）視覺調色盤。
//!
//! 色彩數值對齊 Apple Human Interface Guidelines（macOS System Colors）與毛玻璃高光折射層次。

#![forbid(unsafe_code)]

use deskkit_common::{ColorRgba, SemanticColor, ThemeMode};

use crate::manager_center::HighContrastPalette;

/// 小工具卡片調色盤（涵蓋毛玻璃材質、邊緣折射高光、按鈕三態與全語意色彩）。
#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    /// 卡片材質著色層（疊於自模糊桌布之上，決定玻璃的明度與通透度）
    pub surface_bg: ColorRgba,
    /// 無桌布降級時的近不透明基底
    pub surface_bg_fallback: ColorRgba,
    /// 卡片頂部鏡面柔光起始色（向下衰減至透明）
    pub surface_top_sheen: ColorRgba,
    /// 內緣折射高光（頂部）
    pub surface_border: ColorRgba,
    /// 內緣折射高光（下半部衰減後）
    pub surface_border_bottom: ColorRgba,
    /// 外緣陰影髮絲線（確保卡片在亮色桌布上輪廓清晰）
    pub surface_edge_shadow: ColorRgba,
    /// 卡片投影靜止時的不透明度（拿起時再加深）
    pub shadow_alpha: f32,
    /// 卡片內極細分隔線
    pub separator: ColorRgba,
    /// 按鈕膠囊靜止底色
    pub button_bg: ColorRgba,
    /// 按鈕膠囊懸停底色
    pub button_hover_bg: ColorRgba,
    /// 按鈕膠囊按壓底色
    pub button_pressed_bg: ColorRgba,
    /// 按鈕膠囊描邊（一般主題為透明，僅高對比模式啟用）
    pub button_border: ColorRgba,
    /// 主文字色
    pub text_primary: ColorRgba,
    /// 次要說明文字色
    pub text_secondary: ColorRgba,
    /// 中性軌道色（進度條底軌）
    pub gauge_track: ColorRgba,
    /// 圓環儀表底軌相對於語意色的透明度倍率
    pub gauge_track_tint_alpha: f32,
    /// 強調色（Apple System Blue）
    pub accent: ColorRgba,
    /// 正常 / 良好（Apple System Green）
    pub success: ColorRgba,
    /// 警戒（Apple System Orange）
    pub warning: ColorRgba,
    /// 高負載 / 危險（Apple System Red）
    pub danger: ColorRgba,
}

impl ThemePalette {
    /// 依主題模式回傳預設調色盤。
    #[must_use]
    pub const fn for_mode(mode: ThemeMode) -> Self {
        Self::for_mode_with_tint(mode, None)
    }

    /// 依主題模式與選配桌布主色調（供 `ThemeMode::Tinted` 動態取色）產出調色盤。
    #[must_use]
    pub const fn for_mode_with_tint(mode: ThemeMode, wallpaper_tint: Option<ColorRgba>) -> Self {
        const CLEAR: ColorRgba = ColorRgba::new(0.0, 0.0, 0.0, 0.0);
        match mode {
            ThemeMode::Light => Self {
                surface_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.98),
                surface_bg_fallback: ColorRgba::new(0.955, 0.955, 0.965, 0.96),
                surface_top_sheen: ColorRgba::new(1.0, 1.0, 1.0, 0.10),
                surface_border: ColorRgba::new(1.0, 1.0, 1.0, 0.70),
                surface_border_bottom: ColorRgba::new(1.0, 1.0, 1.0, 0.38),
                surface_edge_shadow: ColorRgba::new(0.0, 0.0, 0.0, 0.04),
                shadow_alpha: 0.16,

                separator: ColorRgba::new(0.235, 0.235, 0.263, 0.14),
                button_bg: ColorRgba::new(0.46, 0.46, 0.50, 0.12),
                button_hover_bg: ColorRgba::new(0.46, 0.46, 0.50, 0.22),
                button_pressed_bg: ColorRgba::new(0.46, 0.46, 0.50, 0.32),
                button_border: CLEAR,
                text_primary: ColorRgba::new(0.0, 0.0, 0.0, 0.88),
                text_secondary: ColorRgba::new(0.235, 0.235, 0.263, 0.78),
                gauge_track: ColorRgba::new(0.46, 0.46, 0.50, 0.16),
                gauge_track_tint_alpha: 0.20,
                accent: ColorRgba::new(0.0, 0.478, 1.0, 1.0),
                success: ColorRgba::new(0.204, 0.78, 0.349, 1.0),
                warning: ColorRgba::new(1.0, 0.584, 0.0, 1.0),
                danger: ColorRgba::new(1.0, 0.231, 0.188, 1.0),
            },
            ThemeMode::Dark => Self {
                surface_bg: ColorRgba::new(0.105, 0.105, 0.118, 0.975),
                surface_bg_fallback: ColorRgba::new(0.11, 0.11, 0.122, 0.94),
                surface_top_sheen: ColorRgba::new(1.0, 1.0, 1.0, 0.065),
                surface_border: ColorRgba::new(1.0, 1.0, 1.0, 0.17),
                surface_border_bottom: ColorRgba::new(1.0, 1.0, 1.0, 0.045),
                surface_edge_shadow: ColorRgba::new(0.0, 0.0, 0.0, 0.32),
                shadow_alpha: 0.34,

                separator: ColorRgba::new(1.0, 1.0, 1.0, 0.10),
                button_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.12),
                button_hover_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.20),
                button_pressed_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.30),
                button_border: CLEAR,
                text_primary: ColorRgba::new(1.0, 1.0, 1.0, 0.96),
                text_secondary: ColorRgba::new(0.92, 0.92, 0.96, 0.62),
                gauge_track: ColorRgba::new(1.0, 1.0, 1.0, 0.13),
                gauge_track_tint_alpha: 0.22,
                accent: ColorRgba::new(0.039, 0.518, 1.0, 1.0),
                success: ColorRgba::new(0.188, 0.82, 0.345, 1.0),
                warning: ColorRgba::new(1.0, 0.624, 0.039, 1.0),
                danger: ColorRgba::new(1.0, 0.271, 0.227, 1.0),
            },
            ThemeMode::Tinted => {
                let (bg_r, bg_g, bg_b) = match wallpaper_tint {
                    Some(c) => (c.r * 0.35 + 0.08, c.g * 0.35 + 0.08, c.b * 0.35 + 0.10),
                    None => (0.13, 0.145, 0.19),
                };
                Self {
                    surface_bg: ColorRgba::new(bg_r, bg_g, bg_b, 0.50),
                    surface_bg_fallback: ColorRgba::new(bg_r, bg_g, bg_b, 0.90),
                    surface_top_sheen: ColorRgba::new(1.0, 1.0, 1.0, 0.09),
                    surface_border: ColorRgba::new(1.0, 1.0, 1.0, 0.30),
                    surface_border_bottom: ColorRgba::new(1.0, 1.0, 1.0, 0.08),
                    surface_edge_shadow: ColorRgba::new(0.0, 0.0, 0.0, 0.26),
                    shadow_alpha: 0.30,

                    separator: ColorRgba::new(1.0, 1.0, 1.0, 0.11),
                    button_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.13),
                    button_hover_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.21),
                    button_pressed_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.31),
                    button_border: CLEAR,
                    text_primary: ColorRgba::new(1.0, 1.0, 1.0, 0.95),
                    text_secondary: ColorRgba::new(0.92, 0.93, 0.97, 0.66),
                    gauge_track: ColorRgba::new(1.0, 1.0, 1.0, 0.16),
                    gauge_track_tint_alpha: 0.24,
                    accent: ColorRgba::new(0.95, 0.96, 0.99, 0.95),
                    success: ColorRgba::new(0.80, 0.96, 0.85, 0.94),
                    warning: ColorRgba::new(0.99, 0.90, 0.72, 0.94),
                    danger: ColorRgba::new(0.99, 0.76, 0.76, 0.94),
                }
            }
            // 沒有系統色可用時（例如 const 情境）的後備：等同 Windows「高對比黑」。
            // 實際繪製一律改用 [`Self::high_contrast_from`] 與目前的系統色
            ThemeMode::HighContrast => {
                Self::high_contrast_from(&HighContrastPalette::high_contrast_black())
            }
        }
    }

    /// 由 Windows 高對比系統色（與管理中心同一個來源：[`HighContrastPalette`]）推導卡片調色盤。
    ///
    /// 所有顏色都取自系統色且不透明：背景 = `COLOR_WINDOW`、文字與邊框 = `COLOR_WINDOWTEXT`、
    /// 強調與正常狀態 = `COLOR_HIGHLIGHT`、警戒與危險 = `COLOR_HOTLIGHT`、底軌 = `COLOR_GRAYTEXT`、
    /// 按鈕外框 = `COLOR_BTNTEXT`。使用者自訂的高對比配色（例如白底）因此也會正確套用到卡片。
    #[must_use]
    pub const fn high_contrast_from(sys: &HighContrastPalette) -> Self {
        const CLEAR: ColorRgba = ColorRgba::new(0.0, 0.0, 0.0, 0.0);
        const fn with_alpha(c: ColorRgba, a: f32) -> ColorRgba {
            ColorRgba::new(c.r, c.g, c.b, a)
        }
        Self {
            surface_bg: with_alpha(sys.window, 0.96),
            surface_bg_fallback: with_alpha(sys.window, 1.0),
            surface_top_sheen: CLEAR,
            surface_border: sys.window_text,
            surface_border_bottom: sys.window_text,
            surface_edge_shadow: CLEAR,
            shadow_alpha: 0.0,

            separator: with_alpha(sys.window_text, 0.60),
            button_bg: sys.window,
            button_hover_bg: with_alpha(sys.highlight, 0.30),
            button_pressed_bg: with_alpha(sys.highlight, 0.55),
            button_border: sys.button_text,
            text_primary: sys.window_text,
            text_secondary: sys.window_text,
            gauge_track: sys.gray_text,
            gauge_track_tint_alpha: 0.38,
            accent: sys.highlight,
            success: sys.highlight,
            warning: sys.hot_light,
            danger: sys.hot_light,
        }
    }

    /// 依語意色列舉映射至實際 RGBA 色彩。
    #[must_use]
    pub const fn resolve_semantic(self, semantic: SemanticColor) -> ColorRgba {
        match semantic {
            SemanticColor::Primary => self.text_primary,
            SemanticColor::Secondary => self.text_secondary,
            SemanticColor::Accent => self.accent,
            SemanticColor::Success => self.success,
            SemanticColor::Warning => self.warning,
            SemanticColor::Danger => self.danger,
        }
    }

    /// 為語意色產生略微提亮的漸層高光色（用於圓環、進度條頂端與微光效果）。
    #[must_use]
    pub const fn highlight_tint(c: ColorRgba) -> ColorRgba {
        ColorRgba::new(
            if c.r + 0.18 > 1.0 { 1.0 } else { c.r + 0.18 },
            if c.g + 0.18 > 1.0 { 1.0 } else { c.g + 0.18 },
            if c.b + 0.18 > 1.0 { 1.0 } else { c.b + 0.18 },
            c.a,
        )
    }

    /// 套用 macOS Sonoma 前景視窗淡化／單色低干擾過渡（`factor` 為 `0.0` 鮮明原色 → `1.0` 柔和單色低干擾）。
    #[must_use]
    pub fn apply_sonoma_fade(self, factor: f32) -> Self {
        let t = factor.clamp(0.0, 1.0);
        if t <= 0.001 {
            return self;
        }
        let desat = |c: ColorRgba, alpha_mul: f32| -> ColorRgba {
            let luma = (c.r * 0.299 + c.g * 0.587 + c.b * 0.114).clamp(0.0, 1.0);
            // 溫潤中性灰白調（對齊 macOS Sonoma 桌布單色小工具質感）
            let mono = (luma * 0.55 + 0.36).clamp(0.0, 1.0);
            ColorRgba::new(
                c.r + (mono - c.r) * t * 0.85,
                c.g + (mono - c.g) * t * 0.85,
                c.b + (mono - c.b) * t * 0.85,
                c.a * (1.0 - (1.0 - alpha_mul) * t),
            )
        };
        Self {
            surface_bg: ColorRgba::new(
                self.surface_bg.r,
                self.surface_bg.g,
                self.surface_bg.b,
                self.surface_bg.a * (1.0 - 0.16 * t),
            ),
            surface_bg_fallback: ColorRgba::new(
                self.surface_bg_fallback.r,
                self.surface_bg_fallback.g,
                self.surface_bg_fallback.b,
                self.surface_bg_fallback.a * (1.0 - 0.14 * t),
            ),
            surface_top_sheen: ColorRgba::new(
                self.surface_top_sheen.r,
                self.surface_top_sheen.g,
                self.surface_top_sheen.b,
                self.surface_top_sheen.a * (1.0 - 0.45 * t),
            ),
            text_primary: desat(self.text_primary, 0.78),
            text_secondary: desat(self.text_secondary, 0.72),
            accent: desat(self.accent, 0.72),
            success: desat(self.success, 0.72),
            warning: desat(self.warning, 0.72),
            danger: desat(self.danger, 0.74),
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_contrast_card_palette_follows_the_system_colours() {
        // 高對比白：白底黑字，強調色是系統的選取色，不再寫死成黑底白字黃框
        let white = HighContrastPalette::high_contrast_white();
        let card = ThemePalette::high_contrast_from(&white);
        assert_eq!(card.text_primary, white.window_text);
        assert_eq!(card.text_secondary, white.window_text);
        assert_eq!(card.surface_bg_fallback, white.window);
        assert_eq!(card.surface_border, white.window_text);
        assert_eq!(card.button_border, white.button_text);
        assert_eq!(card.accent, white.highlight);
        assert_eq!(card.danger, white.hot_light);
        // 使用者自訂的配色（例如深藍底、米色字）也直接套用
        let custom = HighContrastPalette {
            window: ColorRgba::new(0.0, 0.0, 0.3, 1.0),
            window_text: ColorRgba::new(1.0, 0.95, 0.8, 1.0),
            ..HighContrastPalette::high_contrast_black()
        };
        let card = ThemePalette::high_contrast_from(&custom);
        assert_eq!(card.text_primary, custom.window_text);
        assert!((card.surface_bg.b - 0.3).abs() < f32::EPSILON);
        assert!(card.shadow_alpha.abs() < f32::EPSILON);
    }
}
