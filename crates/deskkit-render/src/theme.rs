//! Quiet Glass 淺色 / 深色 / 桌布取色（Tinted）/ 高對比無障礙（HighContrast）視覺調色盤。
//!
//! 色彩數值對齊 Quiet Glass 設計語言規範（`docs/DESIGN_LANGUAGE.md`）與 Apple Human Interface Guidelines。

#![forbid(unsafe_code)]

use deskkit_common::{ColorRgba, SemanticColor, ThemeMode, WidgetToneConfig, hsl_to_rgba};

use crate::manager_center::HighContrastPalette;

/// 小工具卡片調色盤（涵蓋毛玻璃材質、方向性切邊與頂部內高光、Elevated 按鈕三態與全語意色彩）。
#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    /// 卡片材質著色層（疊於自模糊桌布之上，決定玻璃的明度與通透度）
    pub surface_bg: ColorRgba,
    /// 無桌布降級時的近不透明基底
    pub surface_bg_fallback: ColorRgba,
    /// 卡片頂部 1 DIP 極細內高光（模擬 `inset 0 1px 0 0 rgba(255,255,255,0.14)`）
    pub surface_top_sheen: ColorRgba,
    /// 方向性玻璃切邊（頂部高光起始色）
    pub surface_border: ColorRgba,
    /// 方向性玻璃切邊（底部衰減終點色）
    pub surface_border_bottom: ColorRgba,
    /// 外緣陰影髮絲線（確保卡片在亮色桌布上輪廓清晰）
    pub surface_edge_shadow: ColorRgba,
    /// 卡片投影靜止時的不透明度（拿起時再加深）
    pub shadow_alpha: f32,
    /// 卡片內極細分隔線
    pub separator: ColorRgba,
    /// 按鈕膠囊靜止底色（Elevated 容器底槽）
    pub button_bg: ColorRgba,
    /// 按鈕膠囊懸停底色
    pub button_hover_bg: ColorRgba,
    /// 按鈕膠囊按壓底色
    pub button_pressed_bg: ColorRgba,
    /// 按鈕膠囊頂部極細微高光（一般主題供 Elevated 按鈕立體折射，高對比為透明）
    pub button_top_highlight: ColorRgba,
    /// 按鈕膠囊描邊（一般主題為透明，僅高對比模式啟用）
    pub button_border: ColorRgba,
    /// 主文字色（四層純白階梯第一層）
    pub text_primary: ColorRgba,
    /// 次要說明文字色（四層純白階梯第二層）
    pub text_secondary: ColorRgba,
    /// 第三層次要文字色（單位、時間戳、弱化輔助標註）
    pub text_tertiary: ColorRgba,
    /// 中性軌道色（第四層純白階梯：圓環與進度條底軌）
    pub gauge_track: ColorRgba,
    /// 強調色（Apple System Blue）
    pub accent: ColorRgba,
    /// 強調色漸層高光（Apple Blue Highlight，Dark `#5AC8FA` / Light `#32ADE6`）
    pub accent_highlight: ColorRgba,
    /// 正常 / 良好（Apple System Green）
    pub success: ColorRgba,
    /// 警戒（Apple System Orange）
    pub warning: ColorRgba,
    /// 高負載 / 危險（Apple System Red）
    pub danger: ColorRgba,
    /// 紫色（Apple System Purple）
    pub purple: ColorRgba,
    /// 內建擴充色：青藍（Cyan，Dark `#64D2FF` / Light `#32ADE6`，用於天氣雨滴、冷溫標與網路次線）
    pub cyan: ColorRgba,
    /// 內建擴充色：亮黃（Yellow，Dark `#FFD60A` / Light `#FFCC00`，用於太陽、閃電與暖溫標）
    pub yellow: ColorRgba,
    /// 是否為系統高對比模式（進度條改以實線外框軌道取代雙飽和實心色）
    pub high_contrast: bool,
    /// 動態全玻璃（低不透明度）模式下的文字輕量對比微陰影強度（`0.0` = 停用，高對比恆為 `0.0`）
    pub text_shadow_alpha: f32,
}

impl ThemePalette {
    /// 依主題模式回傳預設調色盤。
    #[must_use]
    pub const fn for_mode(mode: ThemeMode) -> Self {
        Self::for_mode_with_tint(mode, None)
    }

    /// 依主題模式與選配桌布主色調（供 `ThemeMode::Tinted` 動態取色）產出調色盤。
    ///
    /// 四種主題（Light / Dark / Tinted / HighContrast）各一組完整 Quiet Glass Token，
    /// 行數略超 `too_many_lines` 上限屬單表列舉性質，沿用 [`Self::for_mode`] 同源結構不另拆函式。
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub const fn for_mode_with_tint(mode: ThemeMode, wallpaper_tint: Option<ColorRgba>) -> Self {
        const CLEAR: ColorRgba = ColorRgba::new(0.0, 0.0, 0.0, 0.0);
        match mode {
            ThemeMode::Light => Self {
                // Quiet Glass 淺色通透霧白（0.72）：柔和透出模糊桌布，同時維持深墨文字高對比
                surface_bg: ColorRgba::new(0.985, 0.988, 0.995, 0.72),
                surface_bg_fallback: ColorRgba::new(0.965, 0.968, 0.978, 0.90),
                surface_top_sheen: ColorRgba::new(1.0, 1.0, 1.0, 0.55),
                surface_border: ColorRgba::new(1.0, 1.0, 1.0, 0.82),
                surface_border_bottom: ColorRgba::new(1.0, 1.0, 1.0, 0.44),
                surface_edge_shadow: ColorRgba::new(0.0, 0.0, 0.0, 0.05),
                shadow_alpha: 0.16,

                separator: ColorRgba::new(60.0 / 255.0, 60.0 / 255.0, 67.0 / 255.0, 0.10),
                button_bg: ColorRgba::new(0.46, 0.46, 0.50, 0.12),
                button_hover_bg: ColorRgba::new(0.46, 0.46, 0.50, 0.22),
                button_pressed_bg: ColorRgba::new(0.46, 0.46, 0.50, 0.32),
                button_top_highlight: ColorRgba::new(1.0, 1.0, 1.0, 0.50),
                button_border: CLEAR,
                text_primary: ColorRgba::new(0.0, 0.0, 0.0, 0.88),
                text_secondary: ColorRgba::new(60.0 / 255.0, 60.0 / 255.0, 67.0 / 255.0, 0.78),
                text_tertiary: ColorRgba::new(60.0 / 255.0, 60.0 / 255.0, 67.0 / 255.0, 0.52),
                gauge_track: ColorRgba::new(60.0 / 255.0, 60.0 / 255.0, 67.0 / 255.0, 0.14),
                accent: ColorRgba::new(0.0, 122.0 / 255.0, 1.0, 1.0),
                accent_highlight: ColorRgba::new(50.0 / 255.0, 173.0 / 255.0, 230.0 / 255.0, 1.0),
                success: ColorRgba::new(52.0 / 255.0, 199.0 / 255.0, 89.0 / 255.0, 1.0),
                warning: ColorRgba::new(1.0, 149.0 / 255.0, 0.0, 1.0),
                danger: ColorRgba::new(1.0, 59.0 / 255.0, 48.0 / 255.0, 1.0),
                purple: ColorRgba::new(175.0 / 255.0, 82.0 / 255.0, 222.0 / 255.0, 1.0),
                cyan: ColorRgba::new(50.0 / 255.0, 173.0 / 255.0, 230.0 / 255.0, 1.0),
                yellow: ColorRgba::new(1.0, 204.0 / 255.0, 0.0, 1.0),
                high_contrast: false,
                text_shadow_alpha: 0.0,
            },
            ThemeMode::Dark => Self {
                // Quiet Glass 深色毛玻璃基底 rgba(24, 26, 34, 0.52)，搭配方向性切邊 0.22→0.04 與頂部 1px 內高光 0.14
                surface_bg: ColorRgba::new(24.0 / 255.0, 26.0 / 255.0, 34.0 / 255.0, 0.52),
                surface_bg_fallback: ColorRgba::new(24.0 / 255.0, 26.0 / 255.0, 34.0 / 255.0, 0.86),
                surface_top_sheen: ColorRgba::new(1.0, 1.0, 1.0, 0.14),
                surface_border: ColorRgba::new(1.0, 1.0, 1.0, 0.22),
                surface_border_bottom: ColorRgba::new(1.0, 1.0, 1.0, 0.04),
                surface_edge_shadow: ColorRgba::new(0.0, 0.0, 0.0, 0.36),
                shadow_alpha: 0.24,

                separator: ColorRgba::new(1.0, 1.0, 1.0, 0.08),
                button_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.08),
                button_hover_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.14),
                button_pressed_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.20),
                button_top_highlight: ColorRgba::new(1.0, 1.0, 1.0, 0.14),
                button_border: CLEAR,
                text_primary: ColorRgba::new(1.0, 1.0, 1.0, 0.96),
                text_secondary: ColorRgba::new(1.0, 1.0, 1.0, 0.62),
                text_tertiary: ColorRgba::new(1.0, 1.0, 1.0, 0.38),
                gauge_track: ColorRgba::new(1.0, 1.0, 1.0, 0.12),
                accent: ColorRgba::new(10.0 / 255.0, 132.0 / 255.0, 1.0, 1.0),
                accent_highlight: ColorRgba::new(90.0 / 255.0, 200.0 / 255.0, 250.0 / 255.0, 1.0),
                success: ColorRgba::new(48.0 / 255.0, 209.0 / 255.0, 88.0 / 255.0, 1.0),
                warning: ColorRgba::new(1.0, 159.0 / 255.0, 10.0 / 255.0, 1.0),
                danger: ColorRgba::new(1.0, 69.0 / 255.0, 58.0 / 255.0, 1.0),
                purple: ColorRgba::new(191.0 / 255.0, 90.0 / 255.0, 242.0 / 255.0, 1.0),
                cyan: ColorRgba::new(100.0 / 255.0, 210.0 / 255.0, 1.0, 1.0),
                yellow: ColorRgba::new(1.0, 214.0 / 255.0, 10.0 / 255.0, 1.0),
                high_contrast: false,
                text_shadow_alpha: 0.0,
            },
            ThemeMode::Tinted => {
                let (bg_r, bg_g, bg_b) = match wallpaper_tint {
                    Some(c) => (c.r * 0.35 + 0.08, c.g * 0.35 + 0.08, c.b * 0.35 + 0.10),
                    None => (0.13, 0.145, 0.19),
                };
                Self {
                    surface_bg: ColorRgba::new(bg_r, bg_g, bg_b, 0.50),
                    surface_bg_fallback: ColorRgba::new(bg_r, bg_g, bg_b, 0.90),
                    surface_top_sheen: ColorRgba::new(1.0, 1.0, 1.0, 0.20),
                    surface_border: ColorRgba::new(1.0, 1.0, 1.0, 0.30),
                    surface_border_bottom: ColorRgba::new(1.0, 1.0, 1.0, 0.06),
                    surface_edge_shadow: ColorRgba::new(0.0, 0.0, 0.0, 0.26),
                    shadow_alpha: 0.24,

                    separator: ColorRgba::new(1.0, 1.0, 1.0, 0.09),
                    button_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.10),
                    button_hover_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.16),
                    button_pressed_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.24),
                    button_top_highlight: ColorRgba::new(1.0, 1.0, 1.0, 0.18),
                    button_border: CLEAR,
                    text_primary: ColorRgba::new(1.0, 1.0, 1.0, 0.95),
                    text_secondary: ColorRgba::new(1.0, 1.0, 1.0, 0.66),
                    text_tertiary: ColorRgba::new(1.0, 1.0, 1.0, 0.44),
                    gauge_track: ColorRgba::new(1.0, 1.0, 1.0, 0.14),
                    accent: ColorRgba::new(0.95, 0.96, 0.99, 0.95),
                    accent_highlight: ColorRgba::new(0.86, 0.95, 1.0, 0.96),
                    success: ColorRgba::new(0.80, 0.96, 0.85, 0.94),
                    warning: ColorRgba::new(0.99, 0.90, 0.72, 0.94),
                    danger: ColorRgba::new(0.99, 0.76, 0.76, 0.94),
                    purple: ColorRgba::new(0.90, 0.80, 0.99, 0.94),
                    cyan: ColorRgba::new(0.78, 0.94, 1.0, 0.94),
                    yellow: ColorRgba::new(1.0, 0.95, 0.74, 0.94),
                    high_contrast: false,
                    text_shadow_alpha: 0.0,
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
            button_top_highlight: CLEAR,
            button_border: sys.button_text,
            text_primary: sys.window_text,
            text_secondary: sys.window_text,
            text_tertiary: sys.window_text,
            gauge_track: sys.gray_text,
            accent: sys.highlight,
            accent_highlight: sys.highlight,
            success: sys.highlight,
            warning: sys.hot_light,
            danger: sys.hot_light,
            purple: sys.highlight,
            cyan: sys.highlight,
            yellow: sys.hot_light,
            high_contrast: true,
            text_shadow_alpha: 0.0,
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
            SemanticColor::Tertiary => self.text_tertiary,
            SemanticColor::Purple => self.purple,
        }
    }

    /// 語意色用於「文字」時的實際色彩。
    ///
    /// 淺色卡面上，系統綠／橘／紅當小字只有約 2.2:1 的對比，比照 Apple 的無障礙版本
    /// （#248A3D、約 #9E5A00、#D70015）壓暗；圓環、進度條、折線等圖形仍用 [`Self::resolve_semantic`] 的亮色。
    /// 深色卡面、高對比與文字為淺色的著色卡面不變。
    #[must_use]
    pub fn resolve_text_semantic(self, semantic: SemanticColor) -> ColorRgba {
        let base = self.resolve_semantic(semantic);
        let light_surface = self.text_primary.r + self.text_primary.g + self.text_primary.b < 1.5;
        if self.high_contrast || !light_surface {
            return base;
        }
        let (r, g, b) = match semantic {
            SemanticColor::Success => (0.70, 0.70, 0.70),
            // 偏棕的深橘（約 #9E5A00）：太紅會和台股上漲紅混淆
            SemanticColor::Warning => (0.62, 0.62, 0.60),
            SemanticColor::Danger => (0.84, 0.30, 0.45),
            SemanticColor::Purple => (0.78, 0.78, 0.78),
            _ => return base,
        };
        ColorRgba::new(base.r * r, base.g * g, base.b * b, base.a)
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

    /// 套用使用者自訂的小工具色調（色盤色相、飽和度、著色強度與卡片玻璃不透明度）。
    ///
    /// 高對比模式下固定不覆寫任何色彩，維持 Windows 系統無障礙規格。
    #[must_use]
    pub fn apply_widget_tone(self, mode: ThemeMode, tone: WidgetToneConfig) -> Self {
        self.apply_widget_tone_with_backdrop(mode, tone, None)
    }

    /// 套用使用者自訂的小工具色調，並可傳入實機桌布平均亮度（`0.0..=1.0`）以精準判斷純白動態玻璃的文字極性。
    #[must_use]
    pub fn apply_widget_tone_with_backdrop(
        self,
        mode: ThemeMode,
        tone: WidgetToneConfig,
        backdrop_luma: Option<f32>,
    ) -> Self {
        if self.high_contrast || matches!(mode, ThemeMode::HighContrast) {
            return self;
        }
        let tone = tone.sanitized();
        if tone.is_neutral() {
            return self;
        }

        let opacity = tone.opacity_factor();
        let strength = tone.effective_strength();
        let mut out = self;
        if opacity < 0.999 {
            let min_op = f32::from(deskkit_common::MIN_CARD_OPACITY_PCT) / 100.0;
            let norm = ((opacity - min_op) / (1.0 - min_op)).clamp(0.0, 1.0);
            if matches!(mode, ThemeMode::Tinted) {
                // 桌布著色模式預設不透明度 0.50：在 18%..=100% 區間單調映射至 0.12..=0.50
                out.surface_bg.a = 0.12 + (out.surface_bg.a - 0.12) * norm;
            } else {
                // 深色／淺色模式在 18%..=100% 區間單調映射至 0.13..=原不透明度（18% 達 Apple Liquid Glass 通透感）
                out.surface_bg.a = 0.13 + (out.surface_bg.a - 0.13) * norm;
            }
            out.surface_bg_fallback.a =
                (out.surface_bg_fallback.a * (0.28 + 0.72 * norm)).clamp(0.26, 1.0);
            out.shadow_alpha *= 0.45 + 0.55 * norm;

            // 進入「動態全玻璃（Liquid Glass）」區間（<= LIQUID_GLASS_THRESHOLD_PCT）：
            // 強化折射高光邊緣、提升次要文字不透明度，並以柔和文字微陰影維持可讀性（零模糊著色器成本）
            let liquid_threshold = f32::from(deskkit_common::LIQUID_GLASS_THRESHOLD_PCT) / 100.0;
            let glass_boost =
                ((liquid_threshold - opacity) / (liquid_threshold - min_op)).clamp(0.0, 1.0);
            if glass_boost > 0.001 {
                out.surface_border = mix_rgb_add_alpha(
                    out.surface_border,
                    ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                    glass_boost * 0.55,
                    glass_boost * 0.24,
                    0.68,
                );
                out.surface_border_bottom = mix_rgb_add_alpha(
                    out.surface_border_bottom,
                    ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                    glass_boost * 0.40,
                    glass_boost * 0.12,
                    0.34,
                );
                out.surface_top_sheen = mix_rgb_add_alpha(
                    out.surface_top_sheen,
                    ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                    glass_boost * 0.50,
                    glass_boost * 0.14,
                    0.28,
                );
                out.text_secondary.a = out.text_secondary.a.max(0.76 + 0.12 * glass_boost);
                out.text_shadow_alpha = glass_boost * 0.24;
            }
        }
        if strength <= 0.001 {
            return out;
        }
        out.apply_tint_hue(mode, tone, strength, backdrop_luma)
    }

    fn apply_tint_hue(
        mut self,
        mode: ThemeMode,
        tone: WidgetToneConfig,
        strength: f32,
        backdrop_luma: Option<f32>,
    ) -> Self {
        let hue = f32::from(tone.hue_deg);
        let sat = f32::from(tone.saturation_pct) / 100.0;
        let is_frost_white = tone.is_frost_white();
        let is_graphite = tone.is_graphite();

        if is_frost_white {
            return self.apply_frost_white_tint(mode, strength, backdrop_luma);
        }

        match mode {
            ThemeMode::Light => {
                let surface_target = if is_graphite {
                    ColorRgba::new(0.89, 0.895, 0.91, 1.0)
                } else {
                    hsl_to_rgba(hue, sat * 0.46, 0.91, 1.0)
                };
                let rim_target = if is_graphite {
                    ColorRgba::new(0.98, 0.98, 0.99, 1.0)
                } else {
                    hsl_to_rgba(hue, sat * 0.40, 0.97, 1.0)
                };
                let accent_target = if is_graphite {
                    ColorRgba::new(0.38, 0.38, 0.42, 1.0)
                } else {
                    hsl_to_rgba(hue, (sat * 0.92).max(0.54), 0.44, 1.0)
                };
                let bg_mix = strength * 0.48;
                self.surface_bg = mix_rgb(self.surface_bg, surface_target, bg_mix);
                self.surface_bg_fallback =
                    mix_rgb(self.surface_bg_fallback, surface_target, bg_mix);
                self.surface_border = mix_rgb(self.surface_border, rim_target, strength * 0.55);
                self.surface_top_sheen =
                    mix_rgb(self.surface_top_sheen, rim_target, strength * 0.45);
                self.button_bg = mix_rgb(self.button_bg, accent_target, strength * 0.28);
                self.button_hover_bg =
                    mix_rgb(self.button_hover_bg, accent_target, strength * 0.34);
                self.gauge_track = mix_rgb(self.gauge_track, accent_target, strength * 0.22);
                self.accent = mix_rgb(self.accent, accent_target, (strength * 1.15).min(1.0));
            }
            ThemeMode::Dark => {
                let surface_target = if is_graphite {
                    ColorRgba::new(0.18, 0.185, 0.20, 1.0)
                } else {
                    hsl_to_rgba(hue, sat * 0.56, 0.18, 1.0)
                };
                let rim_target = if is_graphite {
                    ColorRgba::new(0.86, 0.87, 0.90, 1.0)
                } else {
                    hsl_to_rgba(hue, sat * 0.62, 0.76, 1.0)
                };
                let accent_target = if is_graphite {
                    ColorRgba::new(0.72, 0.73, 0.77, 1.0)
                } else {
                    hsl_to_rgba(hue, (sat * 0.95).max(0.62), 0.58, 1.0)
                };
                let bg_mix = strength * 0.62;
                self.surface_bg = mix_rgb(self.surface_bg, surface_target, bg_mix);
                self.surface_bg_fallback =
                    mix_rgb(self.surface_bg_fallback, surface_target, bg_mix);
                self.surface_border = mix_rgb_add_alpha(
                    self.surface_border,
                    rim_target,
                    strength * 0.70,
                    strength * 0.10,
                    0.42,
                );
                self.surface_top_sheen = mix_rgb_add_alpha(
                    self.surface_top_sheen,
                    rim_target,
                    strength * 0.65,
                    strength * 0.06,
                    0.24,
                );
                self.button_bg = mix_rgb(self.button_bg, rim_target, strength * 0.26);
                self.button_hover_bg = mix_rgb(self.button_hover_bg, rim_target, strength * 0.32);
                self.gauge_track = mix_rgb(self.gauge_track, rim_target, strength * 0.24);
                self.accent = mix_rgb(self.accent, accent_target, (strength * 1.15).min(1.0));
            }
            ThemeMode::Tinted => {
                let surface_target = if is_graphite {
                    ColorRgba::new(0.20, 0.21, 0.23, 1.0)
                } else {
                    hsl_to_rgba(hue, sat * 0.55, 0.22, 1.0)
                };
                let accent_target = if is_graphite {
                    ColorRgba::new(0.88, 0.89, 0.92, 0.96)
                } else {
                    hsl_to_rgba(hue, sat * 0.45, 0.84, 0.96)
                };
                let bg_mix = strength.powf(0.85);
                self.surface_bg = mix_rgb(self.surface_bg, surface_target, bg_mix);
                self.surface_bg_fallback =
                    mix_rgb(self.surface_bg_fallback, surface_target, bg_mix);
                self.surface_border = mix_rgb(self.surface_border, accent_target, strength * 0.55);
                self.accent = mix_rgb(self.accent, accent_target, strength);
            }
            ThemeMode::HighContrast => {}
        }
        self
    }

    /// 套用「純白／霧白（Frost White）」高明度無彩玻璃著色；滑桿由 0% 連續平滑過渡至 100%，
    /// 不改動不透明度意義，並依實際合成背景對比度自動選擇深墨或亮白文字確保可讀性。
    fn apply_frost_white_tint(
        mut self,
        mode: ThemeMode,
        strength: f32,
        backdrop_luma: Option<f32>,
    ) -> Self {
        let pure_white = ColorRgba::new(0.985, 0.99, 1.0, 1.0);
        // 純白霧玻璃外緣隨強度平滑收斂為清透淡影，避免 0%→1% 突兀跳變
        let target_edge_a = self.surface_edge_shadow.a.min(0.09);
        self.surface_edge_shadow.a += (target_edge_a - self.surface_edge_shadow.a) * strength;
        match mode {
            ThemeMode::Light => {
                let bg_mix = (strength * 0.85).clamp(0.0, 0.85);
                self.surface_bg = mix_rgb(self.surface_bg, pure_white, bg_mix);
                self.surface_bg_fallback = mix_rgb(self.surface_bg_fallback, pure_white, bg_mix);
                self.surface_border = mix_rgb_add_alpha(
                    self.surface_border,
                    pure_white,
                    strength * 0.85,
                    strength * 0.22,
                    0.95,
                );
                self.surface_top_sheen = mix_rgb_add_alpha(
                    self.surface_top_sheen,
                    pure_white,
                    strength * 0.85,
                    strength * 0.14,
                    0.72,
                );
                self.accent = mix_rgb(
                    self.accent,
                    ColorRgba::new(0.18, 0.44, 0.88, 1.0),
                    strength * 0.35,
                );
                self.text_shadow_alpha *= 1.0 - strength;
            }
            ThemeMode::Dark | ThemeMode::Tinted => {
                // 與其他色票一致：著色強度 0%→100% 單調連續混合至純白霧玻璃，不透明度仍由 opacity 滑桿獨立控制
                let bg_mix = (strength * 0.94).clamp(0.0, 0.94);
                self.surface_bg = mix_rgb(self.surface_bg, pure_white, bg_mix);
                self.surface_bg_fallback = mix_rgb(self.surface_bg_fallback, pure_white, bg_mix);
                self.surface_border = mix_rgb_add_alpha(
                    self.surface_border,
                    pure_white,
                    strength * 0.85,
                    strength * 0.28,
                    0.82,
                );
                self.surface_top_sheen = mix_rgb_add_alpha(
                    self.surface_top_sheen,
                    pure_white,
                    strength * 0.85,
                    strength * 0.14,
                    0.36,
                );
                let eff_alpha = if backdrop_luma.is_some() {
                    self.surface_bg.a
                } else {
                    self.surface_bg_fallback.a
                };
                let back_luma = backdrop_luma.unwrap_or(0.55).clamp(0.0, 1.0);
                let composited = ColorRgba::new(
                    back_luma * (1.0 - eff_alpha) + self.surface_bg.r * eff_alpha,
                    back_luma * (1.0 - eff_alpha) + self.surface_bg.g * eff_alpha,
                    back_luma * (1.0 - eff_alpha) + self.surface_bg.b * eff_alpha,
                    1.0,
                );
                let dark_ink = ColorRgba::new(0.04, 0.05, 0.08, 0.96);
                let white_ink = ColorRgba::new(1.0, 1.0, 1.0, 0.98);
                if wcag_contrast_ratio(dark_ink, composited)
                    >= wcag_contrast_ratio(white_ink, composited)
                {
                    self.text_primary = dark_ink;
                    self.text_secondary = ColorRgba::new(0.14, 0.16, 0.21, 0.86);
                    self.text_tertiary = ColorRgba::new(0.18, 0.20, 0.26, 0.60);
                    self.separator = ColorRgba::new(0.14, 0.16, 0.20, 0.18);
                    self.button_bg = ColorRgba::new(0.12, 0.14, 0.19, 0.12);
                    self.button_hover_bg = ColorRgba::new(0.12, 0.14, 0.19, 0.22);
                    self.button_pressed_bg = ColorRgba::new(0.12, 0.14, 0.19, 0.32);
                    self.button_top_highlight = ColorRgba::new(1.0, 1.0, 1.0, 0.50);
                    self.gauge_track = ColorRgba::new(0.18, 0.20, 0.26, 0.20);
                    self.accent = ColorRgba::new(0.0, 0.44, 0.94, 1.0);
                    self.accent_highlight =
                        ColorRgba::new(50.0 / 255.0, 173.0 / 255.0, 230.0 / 255.0, 1.0);
                    self.success = ColorRgba::new(0.14, 0.64, 0.28, 1.0);
                    self.warning = ColorRgba::new(0.84, 0.45, 0.0, 1.0);
                    self.danger = ColorRgba::new(0.86, 0.16, 0.14, 1.0);
                    self.purple = ColorRgba::new(0.54, 0.24, 0.72, 1.0);
                    self.cyan = ColorRgba::new(50.0 / 255.0, 173.0 / 255.0, 230.0 / 255.0, 1.0);
                    self.yellow = ColorRgba::new(0.84, 0.62, 0.0, 1.0);
                    self.text_shadow_alpha = 0.0;
                } else {
                    self.text_primary = white_ink;
                    self.text_secondary = ColorRgba::new(1.0, 1.0, 1.0, 0.86);
                    self.text_tertiary = ColorRgba::new(1.0, 1.0, 1.0, 0.62);
                    self.accent = mix_rgb(self.accent, pure_white, strength * 0.28);
                }
            }
            ThemeMode::HighContrast => {}
        }
        self
    }

    /// 套用 macOS Sonoma 前景視窗淡化／單色低干擾過渡（`factor` 為 `0.0` 鮮明原色 → `1.0` 柔和單色低干擾）。
    ///
    /// 高對比模式下固定不淡化、不去飽和，維持 Windows 系統無障礙對比度。
    #[must_use]
    pub fn apply_sonoma_fade(self, factor: f32) -> Self {
        let t = factor.clamp(0.0, 1.0);
        if self.high_contrast || t <= 0.001 {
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
            button_top_highlight: ColorRgba::new(
                self.button_top_highlight.r,
                self.button_top_highlight.g,
                self.button_top_highlight.b,
                self.button_top_highlight.a * (1.0 - 0.45 * t),
            ),
            text_primary: desat(self.text_primary, 0.78),
            text_secondary: desat(self.text_secondary, 0.72),
            text_tertiary: desat(self.text_tertiary, 0.68),
            accent: desat(self.accent, 0.72),
            accent_highlight: desat(self.accent_highlight, 0.72),
            success: desat(self.success, 0.72),
            warning: desat(self.warning, 0.72),
            danger: desat(self.danger, 0.74),
            purple: desat(self.purple, 0.72),
            cyan: desat(self.cyan, 0.72),
            yellow: desat(self.yellow, 0.72),
            ..self
        }
    }
}

/// 依比例線性混合兩個色彩的 RGB（保留基底的 Alpha）。
fn mix_rgb(base: ColorRgba, target: ColorRgba, t: f32) -> ColorRgba {
    let t = t.clamp(0.0, 1.0);
    ColorRgba::new(
        base.r + (target.r - base.r) * t,
        base.g + (target.g - base.g) * t,
        base.b + (target.b - base.b) * t,
        base.a,
    )
}

/// 混合 RGB 並同步微幅提升不透明度（供玻璃邊緣高光使用；不低於原基底不透明度）。
fn mix_rgb_add_alpha(
    base: ColorRgba,
    target: ColorRgba,
    t: f32,
    alpha_add: f32,
    alpha_max: f32,
) -> ColorRgba {
    let mixed = mix_rgb(base, target, t);
    let cap = alpha_max.max(base.a).min(1.0);
    ColorRgba::new(
        mixed.r,
        mixed.g,
        mixed.b,
        (base.a + alpha_add).clamp(0.0, cap),
    )
}

/// 計算兩個不透明 sRGB 色彩的 WCAG 2.1 相對亮度對比度（1.0..=21.0）。
#[must_use]
pub fn wcag_contrast_ratio(a: ColorRgba, b: ColorRgba) -> f32 {
    fn rel_luma(c: ColorRgba) -> f32 {
        let lin = |v: f32| {
            let v = v.clamp(0.0, 1.0);
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }
    let l1 = rel_luma(a);
    let l2 = rel_luma(b);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// 驗證高對比黑／白卡片調色盤的 WCAG 2.1 對比度與不可覆寫不變式（供 `--audit-layout` 與單元測試共用）。
///
/// 回傳所有違規項目說明；空向量表示全數通過。
#[must_use]
pub fn verify_high_contrast_palettes() -> Vec<String> {
    let mut issues = Vec::new();
    let sample_tone = WidgetToneConfig {
        enabled: true,
        hue_deg: 280,
        saturation_pct: 90,
        strength_pct: 100,
        opacity_pct: 20,
        frost_white: true,
    };
    for (name, sys) in [
        ("高對比黑", HighContrastPalette::high_contrast_black()),
        ("高對比白", HighContrastPalette::high_contrast_white()),
    ] {
        let pal = ThemePalette::high_contrast_from(&sys)
            .apply_widget_tone(ThemeMode::HighContrast, sample_tone)
            .apply_sonoma_fade(1.0);
        let text_cr = wcag_contrast_ratio(pal.text_primary, pal.surface_bg_fallback);
        if text_cr < 7.0 {
            issues.push(format!("{name} 主文字對比度不足：{text_cr:.2}:1 (< 7.0:1)"));
        }
        let accent_cr = wcag_contrast_ratio(pal.accent, pal.surface_bg_fallback);
        if accent_cr < 3.0 {
            issues.push(format!(
                "{name} 強調色／進度條填色對比度不足：{accent_cr:.2}:1 (< 3.0:1)"
            ));
        }
        let border_cr = wcag_contrast_ratio(pal.surface_border, pal.surface_bg_fallback);
        if border_cr < 3.0 {
            issues.push(format!(
                "{name} 邊框／進度條軌道對比度不足：{border_cr:.2}:1 (< 3.0:1)"
            ));
        }
    }
    issues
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

    #[test]
    fn widget_tone_never_alters_high_contrast_or_neutral() {
        let hc = ThemePalette::high_contrast_from(&HighContrastPalette::high_contrast_black());
        let strong = WidgetToneConfig {
            enabled: true,
            hue_deg: 280,
            saturation_pct: 90,
            strength_pct: 100,
            opacity_pct: 60,
            frost_white: false,
        };
        let hc_after = hc.apply_widget_tone(ThemeMode::HighContrast, strong);
        assert_eq!(hc_after.surface_bg, hc.surface_bg);
        assert_eq!(hc_after.accent, hc.accent);
        assert!(hc_after.high_contrast);

        // 高對比模式下 Sonoma 前景淡化也不得改動任何文字、強調或背景色
        let hc_faded = hc.apply_sonoma_fade(1.0);
        assert_eq!(hc_faded.text_primary, hc.text_primary);
        assert_eq!(hc_faded.accent, hc.accent);
        assert_eq!(hc_faded.surface_bg, hc.surface_bg);

        let dark = ThemePalette::for_mode(ThemeMode::Dark);
        let unchanged = dark.apply_widget_tone(ThemeMode::Dark, WidgetToneConfig::default());
        assert_eq!(unchanged.surface_bg, dark.surface_bg);
        assert_eq!(unchanged.accent, dark.accent);

        let tinted_dark = dark.apply_widget_tone(ThemeMode::Dark, strong);
        assert!(tinted_dark.surface_bg.a < dark.surface_bg.a);
        assert_ne!(tinted_dark.accent, dark.accent);
        assert!(tinted_dark.surface_bg.r > dark.surface_bg.r);
    }

    #[test]
    fn tinted_mode_opacity_is_strictly_monotonic_and_strength_is_continuous() {
        let base = ThemePalette::for_mode(ThemeMode::Tinted);
        let at_opacity = |pct: u8| {
            base.apply_widget_tone(
                ThemeMode::Tinted,
                WidgetToneConfig {
                    opacity_pct: pct,
                    ..WidgetToneConfig::default()
                },
            )
            .surface_bg
            .a
        };
        let a18 = at_opacity(18);
        let a35 = at_opacity(35);
        let a55 = at_opacity(55);
        let a75 = at_opacity(75);
        let a100 = at_opacity(100);
        assert!(a18 < a35 && a35 < a55 && a55 < a75 && a75 < a100);

        // 動態全玻璃（<= 52%）啟用高光邊框、次要文字補亮與柔和微陰影保護，高對比模式固定停用
        let liquid = ThemePalette::for_mode(ThemeMode::Dark).apply_widget_tone(
            ThemeMode::Dark,
            WidgetToneConfig {
                opacity_pct: 22,
                ..WidgetToneConfig::default()
            },
        );
        assert!(liquid.surface_bg.a < 0.25);
        assert!(liquid.text_shadow_alpha > 0.15 && liquid.text_shadow_alpha <= 0.28);
        assert!(liquid.text_secondary.a >= 0.80);
        assert!(liquid.surface_border.a > ThemePalette::for_mode(ThemeMode::Dark).surface_border.a);

        // 純白／霧白在中性／亮背景（含動態全玻璃）依實際合成對比度自動選擇深墨或亮白文字
        let frost = ThemePalette::for_mode(ThemeMode::Dark)
            .apply_widget_tone(ThemeMode::Dark, WidgetToneConfig::default().with_swatch(1));
        assert!(frost.surface_bg.r > 0.35);
        assert!(
            frost.surface_edge_shadow.a
                < ThemePalette::for_mode(ThemeMode::Dark)
                    .surface_edge_shadow
                    .a
        );
        assert!(
            wcag_contrast_ratio(frost.text_primary, frost.surface_bg_fallback) >= 4.5,
            "純白霧玻璃文字對比度需足夠清晰"
        );
        let frost_liquid_light_bg = ThemePalette::for_mode(ThemeMode::Dark)
            .apply_widget_tone_with_backdrop(
                ThemeMode::Dark,
                WidgetToneConfig {
                    opacity_pct: 26,
                    ..WidgetToneConfig::default().with_swatch(1)
                },
                Some(0.65),
            );
        assert!(frost_liquid_light_bg.text_primary.r < 0.2);
        assert!(frost_liquid_light_bg.text_secondary.a >= 0.84);
        assert!(frost_liquid_light_bg.text_shadow_alpha <= 0.001);

        let frost_liquid_dark_bg = ThemePalette::for_mode(ThemeMode::Dark)
            .apply_widget_tone_with_backdrop(
                ThemeMode::Dark,
                WidgetToneConfig {
                    opacity_pct: 26,
                    ..WidgetToneConfig::default().with_swatch(1)
                },
                Some(0.12),
            );
        assert!(frost_liquid_dark_bg.text_primary.r > 0.9);
        assert!(frost_liquid_dark_bg.text_secondary.a >= 0.84);
    }

    #[test]
    fn all_swatches_preserve_opacity_and_scale_strength_continuously() {
        // 所有色票（含純白與石墨灰）在相同不透明度下 surface_bg.a 一致，且 0%→1% 無突兀跳變
        for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Tinted] {
            let pal_base = ThemePalette::for_mode(mode);
            let ref_alpha = pal_base
                .apply_widget_tone(
                    mode,
                    WidgetToneConfig {
                        enabled: false,
                        strength_pct: 60,
                        opacity_pct: 55,
                        ..WidgetToneConfig::default()
                    },
                )
                .surface_bg
                .a;
            for idx in 0..deskkit_common::TINT_SWATCHES.len() {
                let t = WidgetToneConfig {
                    strength_pct: 60,
                    opacity_pct: 55,
                    ..WidgetToneConfig::default()
                }
                .with_swatch(idx);
                let out = pal_base.apply_widget_tone(mode, t);
                assert!(
                    (out.surface_bg.a - ref_alpha).abs() < 1e-5,
                    "mode={mode:?} swatch={idx} 不透明度不得隨色票改變"
                );
                let t1 = WidgetToneConfig {
                    strength_pct: 1,
                    opacity_pct: 100,
                    ..t
                };
                let s0 = pal_base.apply_widget_tone(mode, WidgetToneConfig::default());
                let s1 = pal_base.apply_widget_tone(mode, t1);
                let max_delta = (s1.surface_bg.r - s0.surface_bg.r)
                    .abs()
                    .max((s1.surface_bg.g - s0.surface_bg.g).abs())
                    .max((s1.surface_bg.b - s0.surface_bg.b).abs());
                assert!(
                    max_delta < 0.04,
                    "mode={mode:?} swatch={idx} 1% 著色不應有突兀跳變：{max_delta}"
                );
            }
        }
    }

    #[test]
    fn high_contrast_wcag_audit_passes_with_zero_issues() {
        assert_eq!(verify_high_contrast_palettes(), Vec::<String>::new());
    }

    #[test]
    fn light_cards_use_darker_semantic_text_colors() {
        let light = ThemePalette::for_mode(ThemeMode::Light);
        let text = light.resolve_text_semantic(SemanticColor::Success);
        let graphic = light.resolve_semantic(SemanticColor::Success);
        assert!(text.g < graphic.g * 0.75, "淺色卡面的綠色小字應壓暗");
        assert_eq!(
            light.resolve_text_semantic(SemanticColor::Primary),
            light.resolve_semantic(SemanticColor::Primary)
        );
        let dark = ThemePalette::for_mode(ThemeMode::Dark);
        assert_eq!(
            dark.resolve_text_semantic(SemanticColor::Warning),
            dark.resolve_semantic(SemanticColor::Warning)
        );
    }

    #[test]
    fn quiet_glass_dark_palette_matches_specification() {
        let dark = ThemePalette::for_mode(ThemeMode::Dark);
        let approx = |a: f32, b: f32| (a - b).abs() < 1e-4;
        let approx_rgba = |c: ColorRgba, r: f32, g: f32, b: f32, a: f32| {
            approx(c.r, r) && approx(c.g, g) && approx(c.b, b) && approx(c.a, a)
        };

        // 玻璃著色基底 rgba(24, 26, 34, 0.52) 與無桌布降級 0.86
        assert!(approx_rgba(
            dark.surface_bg,
            24.0 / 255.0,
            26.0 / 255.0,
            34.0 / 255.0,
            0.52
        ));
        assert!(approx_rgba(
            dark.surface_bg_fallback,
            24.0 / 255.0,
            26.0 / 255.0,
            34.0 / 255.0,
            0.86
        ));
        // 方向性玻璃切邊 0.22 -> 0.04、頂部 1px 內高光 0.14、外陰影 0.24
        assert!(approx_rgba(dark.surface_border, 1.0, 1.0, 1.0, 0.22));
        assert!(approx_rgba(dark.surface_border_bottom, 1.0, 1.0, 1.0, 0.04));
        assert!(approx_rgba(dark.surface_top_sheen, 1.0, 1.0, 1.0, 0.14));
        assert!(approx(dark.shadow_alpha, 0.24));

        // 四層純白不透明度階梯 + 極細分隔線
        assert!(approx_rgba(dark.text_primary, 1.0, 1.0, 1.0, 0.96));
        assert!(approx_rgba(dark.text_secondary, 1.0, 1.0, 1.0, 0.62));
        assert!(approx_rgba(dark.text_tertiary, 1.0, 1.0, 1.0, 0.38));
        assert!(approx_rgba(dark.gauge_track, 1.0, 1.0, 1.0, 0.12));
        assert!(approx_rgba(dark.separator, 1.0, 1.0, 1.0, 0.08));

        // Elevated 按鈕三態 + 頂部微高光
        assert!(approx_rgba(dark.button_bg, 1.0, 1.0, 1.0, 0.08));
        assert!(approx_rgba(dark.button_hover_bg, 1.0, 1.0, 1.0, 0.14));
        assert!(approx_rgba(dark.button_pressed_bg, 1.0, 1.0, 1.0, 0.20));
        assert!(approx_rgba(dark.button_top_highlight, 1.0, 1.0, 1.0, 0.14));

        // Apple 校準語意色與內建擴充色（BlueHighlight / Cyan / Yellow）
        assert!(approx_rgba(
            dark.accent,
            10.0 / 255.0,
            132.0 / 255.0,
            1.0,
            1.0
        ));
        assert!(approx_rgba(
            dark.accent_highlight,
            90.0 / 255.0,
            200.0 / 255.0,
            250.0 / 255.0,
            1.0
        ));
        assert!(approx_rgba(
            dark.cyan,
            100.0 / 255.0,
            210.0 / 255.0,
            1.0,
            1.0
        ));
        assert!(approx_rgba(
            dark.yellow,
            1.0,
            214.0 / 255.0,
            10.0 / 255.0,
            1.0
        ));
    }

    #[test]
    fn quiet_glass_light_tinted_high_contrast_and_opacity_slider_invariants() {
        let approx = |a: f32, b: f32| (a - b).abs() < 1e-4;

        let light = ThemePalette::for_mode(ThemeMode::Light);
        assert!(approx(light.surface_bg.a, 0.72));
        assert!(approx(light.surface_bg_fallback.a, 0.90));
        assert!(approx(light.surface_top_sheen.a, 0.55));
        assert!(approx(light.shadow_alpha, 0.16));
        assert!(approx(light.button_top_highlight.a, 0.50));
        assert!(approx(light.accent_highlight.r, 50.0 / 255.0));
        assert!(approx(light.cyan.g, 173.0 / 255.0));
        assert!(approx(light.yellow.g, 204.0 / 255.0));

        let tinted = ThemePalette::for_mode(ThemeMode::Tinted);
        assert!(approx(tinted.surface_top_sheen.a, 0.20));
        assert!(approx(tinted.shadow_alpha, 0.24));
        assert!(approx(tinted.button_top_highlight.a, 0.18));

        let hc_sys = HighContrastPalette::high_contrast_white();
        let hc = ThemePalette::high_contrast_from(&hc_sys);
        assert!(approx(hc.surface_top_sheen.a, 0.0));
        assert!(approx(hc.shadow_alpha, 0.0));
        assert!(approx(hc.button_top_highlight.a, 0.0));
        assert_eq!(hc.accent_highlight, hc_sys.highlight);
        assert_eq!(hc.cyan, hc_sys.highlight);
        assert_eq!(hc.yellow, hc_sys.hot_light);

        // Dark 與 Light 的不透明度滑桿：100% 維持新基準（0.52 / 0.72），低於 100% 單調平滑降至 0.13
        for (mode, expected_100) in [(ThemeMode::Dark, 0.52_f32), (ThemeMode::Light, 0.72_f32)] {
            let base = ThemePalette::for_mode(mode);
            let a18 = base
                .apply_widget_tone(
                    mode,
                    WidgetToneConfig {
                        opacity_pct: 18,
                        ..WidgetToneConfig::default()
                    },
                )
                .surface_bg
                .a;
            let a50 = base
                .apply_widget_tone(
                    mode,
                    WidgetToneConfig {
                        opacity_pct: 50,
                        ..WidgetToneConfig::default()
                    },
                )
                .surface_bg
                .a;
            let a100 = base
                .apply_widget_tone(
                    mode,
                    WidgetToneConfig {
                        opacity_pct: 100,
                        ..WidgetToneConfig::default()
                    },
                )
                .surface_bg
                .a;
            assert!(approx(a18, 0.13), "{mode:?} opacity 18%={a18}");
            assert!(
                a18 < a50 && a50 < a100,
                "{mode:?} must be strictly monotonic"
            );
            assert!(approx(a100, expected_100), "{mode:?} opacity 100%={a100}");
        }
    }
}
