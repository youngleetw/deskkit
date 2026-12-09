//! macOS Sonoma / Sequoia 風格淺色 / 深色 / 桌布取色（Tinted）/ 高對比無障礙（HighContrast）視覺調色盤。
//!
//! 色彩數值對齊 Apple Human Interface Guidelines（macOS System Colors）與毛玻璃高光折射層次。

#![forbid(unsafe_code)]

use deskkit_common::{ColorRgba, SemanticColor, ThemeMode};

/// 小工具卡片調色盤（涵蓋毛玻璃底色、頂部鏡面光澤、漸層高光邊框、按鈕膠囊與全語意色彩）。
#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    /// 卡片毛玻璃疊加底色（搭配自模糊桌布時呈現通透毛玻璃層次）
    pub surface_bg: ColorRgba,
    /// 無桌布降級時的純色半透明基底
    pub surface_bg_fallback: ColorRgba,
    /// 卡片頂部鏡面高光漸層起始色（模擬 macOS 玻璃上方柔和反光）
    pub surface_top_sheen: ColorRgba,
    /// 卡片頂部極細高光外框色
    pub surface_border: ColorRgba,
    /// 卡片底部柔和外框色（與 `surface_border` 構成立體折射邊框）
    pub surface_border_bottom: ColorRgba,
    /// 卡片頂部內高光色（模擬 macOS 玻璃邊緣折射）
    pub surface_inner_highlight: ColorRgba,
    /// 卡片內極細分隔線
    pub separator: ColorRgba,
    /// 按鈕膠囊背景色
    pub button_bg: ColorRgba,
    /// 按鈕膠囊懸停高光底色
    pub button_hover_bg: ColorRgba,
    /// 按鈕膠囊邊框色
    pub button_border: ColorRgba,
    /// 主文字色
    pub text_primary: ColorRgba,
    /// 次要說明文字色
    pub text_secondary: ColorRgba,
    /// 儀表背景軌道色
    pub gauge_track: ColorRgba,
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
        match mode {
            ThemeMode::Light => Self {
                surface_bg: ColorRgba::new(0.98, 0.985, 1.0, 0.74),
                surface_bg_fallback: ColorRgba::new(0.965, 0.972, 0.99, 0.90),
                surface_top_sheen: ColorRgba::new(1.0, 1.0, 1.0, 0.42),
                surface_border: ColorRgba::new(1.0, 1.0, 1.0, 0.86),
                surface_border_bottom: ColorRgba::new(0.75, 0.78, 0.84, 0.42),
                surface_inner_highlight: ColorRgba::new(1.0, 1.0, 1.0, 0.50),
                separator: ColorRgba::new(0.08, 0.09, 0.12, 0.08),
                button_bg: ColorRgba::new(0.06, 0.08, 0.12, 0.075),
                button_hover_bg: ColorRgba::new(0.06, 0.08, 0.12, 0.14),
                button_border: ColorRgba::new(0.06, 0.08, 0.12, 0.13),
                text_primary: ColorRgba::new(0.11, 0.11, 0.12, 0.96),
                text_secondary: ColorRgba::new(0.40, 0.41, 0.45, 0.90),
                gauge_track: ColorRgba::new(0.10, 0.12, 0.18, 0.12),
                accent: ColorRgba::new(0.0, 0.48, 1.0, 0.98),
                success: ColorRgba::new(0.20, 0.78, 0.35, 0.98),
                warning: ColorRgba::new(1.0, 0.58, 0.0, 0.98),
                danger: ColorRgba::new(1.0, 0.23, 0.19, 0.98),
            },
            ThemeMode::Dark => Self {
                surface_bg: ColorRgba::new(0.09, 0.10, 0.13, 0.54),
                surface_bg_fallback: ColorRgba::new(0.11, 0.12, 0.145, 0.86),
                surface_top_sheen: ColorRgba::new(1.0, 1.0, 1.0, 0.085),
                surface_border: ColorRgba::new(1.0, 1.0, 1.0, 0.24),
                surface_border_bottom: ColorRgba::new(1.0, 1.0, 1.0, 0.08),
                surface_inner_highlight: ColorRgba::new(1.0, 1.0, 1.0, 0.09),
                separator: ColorRgba::new(1.0, 1.0, 1.0, 0.09),
                button_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.10),
                button_hover_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.18),
                button_border: ColorRgba::new(1.0, 1.0, 1.0, 0.16),
                text_primary: ColorRgba::new(0.96, 0.965, 0.98, 0.98),
                text_secondary: ColorRgba::new(0.68, 0.69, 0.73, 0.88),
                gauge_track: ColorRgba::new(1.0, 1.0, 1.0, 0.13),
                accent: ColorRgba::new(0.16, 0.59, 1.0, 0.98),
                success: ColorRgba::new(0.19, 0.82, 0.35, 0.98),
                warning: ColorRgba::new(1.0, 0.62, 0.04, 0.98),
                danger: ColorRgba::new(1.0, 0.27, 0.23, 0.98),
            },
            ThemeMode::Tinted => {
                let (bg_r, bg_g, bg_b) = match wallpaper_tint {
                    Some(c) => (c.r * 0.35 + 0.08, c.g * 0.35 + 0.08, c.b * 0.35 + 0.10),
                    None => (0.13, 0.145, 0.19),
                };
                Self {
                    surface_bg: ColorRgba::new(bg_r, bg_g, bg_b, 0.48),
                    surface_bg_fallback: ColorRgba::new(bg_r, bg_g, bg_b, 0.82),
                    surface_top_sheen: ColorRgba::new(1.0, 1.0, 1.0, 0.11),
                    surface_border: ColorRgba::new(1.0, 1.0, 1.0, 0.28),
                    surface_border_bottom: ColorRgba::new(1.0, 1.0, 1.0, 0.10),
                    surface_inner_highlight: ColorRgba::new(1.0, 1.0, 1.0, 0.11),
                    separator: ColorRgba::new(1.0, 1.0, 1.0, 0.11),
                    button_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.13),
                    button_hover_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.22),
                    button_border: ColorRgba::new(1.0, 1.0, 1.0, 0.22),
                    text_primary: ColorRgba::new(0.97, 0.98, 1.0, 0.96),
                    text_secondary: ColorRgba::new(0.86, 0.88, 0.93, 0.80),
                    gauge_track: ColorRgba::new(1.0, 1.0, 1.0, 0.18),
                    accent: ColorRgba::new(0.95, 0.96, 0.99, 0.95),
                    success: ColorRgba::new(0.80, 0.96, 0.85, 0.94),
                    warning: ColorRgba::new(0.99, 0.90, 0.72, 0.94),
                    danger: ColorRgba::new(0.99, 0.76, 0.76, 0.94),
                }
            }
            ThemeMode::HighContrast => Self {
                surface_bg: ColorRgba::new(0.0, 0.0, 0.0, 0.96),
                surface_bg_fallback: ColorRgba::new(0.0, 0.0, 0.0, 1.0),
                surface_top_sheen: ColorRgba::new(1.0, 1.0, 1.0, 0.0),
                surface_border: ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                surface_border_bottom: ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                surface_inner_highlight: ColorRgba::new(1.0, 1.0, 0.0, 0.60),
                separator: ColorRgba::new(1.0, 1.0, 1.0, 0.60),
                button_bg: ColorRgba::new(0.0, 0.0, 0.0, 1.0),
                button_hover_bg: ColorRgba::new(0.18, 0.18, 0.0, 1.0),
                button_border: ColorRgba::new(1.0, 1.0, 0.0, 1.0),
                text_primary: ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                text_secondary: ColorRgba::new(0.90, 0.90, 0.90, 1.0),
                gauge_track: ColorRgba::new(0.35, 0.35, 0.35, 1.0),
                accent: ColorRgba::new(0.20, 0.90, 1.0, 1.0),
                success: ColorRgba::new(0.25, 1.0, 0.35, 1.0),
                warning: ColorRgba::new(1.0, 0.90, 0.0, 1.0),
                danger: ColorRgba::new(1.0, 0.30, 0.30, 1.0),
            },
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
}
