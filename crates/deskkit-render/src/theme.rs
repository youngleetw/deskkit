//! macOS 風格淺色 / 深色 / 單色取色（Tinted）視覺調色盤。

#![forbid(unsafe_code)]

use deskkit_common::{ColorRgba, ThemeMode};

/// 小工具卡片調色盤。
#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    /// 卡片毛玻璃基底色
    pub surface_bg: ColorRgba,
    /// 卡片極細高光邊框色
    pub surface_border: ColorRgba,
    /// 主文字色
    pub text_primary: ColorRgba,
    /// 次要說明文字色
    pub text_secondary: ColorRgba,
    /// 儀表背景軌道色
    pub gauge_track: ColorRgba,
    /// 儀表強調色（Apple Blue / Mint）
    pub accent: ColorRgba,
}

impl ThemePalette {
    /// 依主題模式回傳對應調色盤。
    #[must_use]
    pub const fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self {
                surface_bg: ColorRgba::new(0.97, 0.98, 1.0, 0.72),
                surface_border: ColorRgba::new(1.0, 1.0, 1.0, 0.55),
                text_primary: ColorRgba::new(0.10, 0.11, 0.14, 0.95),
                text_secondary: ColorRgba::new(0.32, 0.35, 0.42, 0.85),
                gauge_track: ColorRgba::new(0.10, 0.12, 0.18, 0.12),
                accent: ColorRgba::new(0.0, 0.48, 1.0, 0.95),
            },
            ThemeMode::Dark => Self {
                surface_bg: ColorRgba::new(0.11, 0.12, 0.15, 0.68),
                surface_border: ColorRgba::new(1.0, 1.0, 1.0, 0.16),
                text_primary: ColorRgba::new(0.96, 0.97, 0.99, 0.96),
                text_secondary: ColorRgba::new(0.70, 0.73, 0.79, 0.82),
                gauge_track: ColorRgba::new(1.0, 1.0, 1.0, 0.14),
                accent: ColorRgba::new(0.20, 0.68, 1.0, 0.98),
            },
            ThemeMode::Tinted => Self {
                surface_bg: ColorRgba::new(0.14, 0.15, 0.18, 0.50),
                surface_border: ColorRgba::new(1.0, 1.0, 1.0, 0.22),
                text_primary: ColorRgba::new(0.95, 0.96, 0.98, 0.92),
                text_secondary: ColorRgba::new(0.84, 0.86, 0.90, 0.72),
                gauge_track: ColorRgba::new(1.0, 1.0, 1.0, 0.18),
                accent: ColorRgba::new(0.95, 0.96, 0.98, 0.90),
            },
        }
    }
}
