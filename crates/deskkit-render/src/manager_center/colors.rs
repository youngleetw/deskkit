//! 管理中心調色盤：玻璃圖層與語意色與桌面小工具卡片共用 [`ThemePalette`] 同一來源
//! （`DESIGN_SYSTEM` §13），高對比軌道則只用 Windows 系統色（[`HighContrastPalette`]）。
//!
//! 圖層原則（`DESIGN_SYSTEM` §2.1）：每張群組卡片一組「底色 → 頂部鏡面柔光 → 內緣髮絲邊框
//! → 外緣陰影」玻璃圖層；卡片內的分隔一律用 `separator` 語意色，不再疊第二層邊框。

use deskkit_common::{ColorRgba, SemanticColor, ThemeMode};
use windows::Win32::Graphics::Gdi::{
    COLOR_BTNTEXT, COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_HOTLIGHT,
    COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor, SYS_COLOR_INDEX,
};

/// 側邊欄選中列（實心強調色底）上的文字色。
const SELECTED_ROW_TEXT: ColorRgba = ColorRgba::new(1.0, 1.0, 1.0, 0.93);

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ManagerColors {
    pub(super) window_bg: ColorRgba,
    pub(super) sidebar_bg: ColorRgba,
    /// 群組卡片玻璃著色層（與 [`crate::theme::ThemePalette::surface_bg`] 同一來源）
    pub(super) card_bg: ColorRgba,
    /// 卡片內緣髮絲邊框（每張卡片只有一層：與 [`Self::separator`] 分工，邊框畫在卡片外廓）
    pub(super) card_border: ColorRgba,
    /// 卡片內的分隔線與細部髮絲（[`crate::theme::ThemePalette::separator`]）
    pub(super) hairline: ColorRgba,
    /// 卡片內的分隔線語意色（與 [`Self::hairline`] 同源；命名以表達用途）
    pub(super) separator: ColorRgba,
    /// 卡片頂部鏡面柔光（向下衰減至透明；高對比為全透明＝不畫）
    pub(super) surface_top_sheen: ColorRgba,
    /// 卡片外緣陰影髮絲線（高對比為全透明＝不畫）
    pub(super) surface_edge_shadow: ColorRgba,
    pub(super) text_primary: ColorRgba,
    pub(super) text_secondary: ColorRgba,
    pub(super) text_muted: ColorRgba,
    pub(super) pill_selected: ColorRgba,
    pub(super) seg_track: ColorRgba,
    pub(super) seg_thumb: ColorRgba,
    pub(super) toggle_off: ColorRgba,
    pub(super) toggle_on: ColorRgba,
    /// 開關開啟時的圓鈕（淺色強調色上改用深色，`FP-23`）
    pub(super) knob_on: ColorRgba,
    /// 「顯示中」狀態點與「已在桌面」勾選徽章（固定綠色，不跟隨強調色）
    pub(super) status_on: ColorRgba,
    /// 填色與卡片對比過低時，主要按鈕與選取膠囊的髮絲外框（`None` 不畫）
    pub(super) accent_border: Option<ColorRgba>,
    /// 套用了 Windows 強調色：開關開啟軌道加 0.5 DIP 內緣髮絲，淺色強調色在白底上也有邊界
    pub(super) system_accent: bool,
    pub(super) accent: ColorRgba,
    pub(super) accent_hover: ColorRgba,
    /// 強調色的元件版本（焦點環、輸入欄外框）：對所在卡片至少 3:1（`FP-23`）
    pub(super) accent_ui: ColorRgba,
    pub(super) control_bg: ColorRgba,
    pub(super) control_hover: ColorRgba,
    /// 按鈕頂緣微高光（1 DIP 亮線，模擬上方光源；高對比為全透明）
    pub(super) button_top_highlight: ColorRgba,
    pub(super) control_border: ColorRgba,
    /// 控制項下緣的接觸陰影（淺色主題才有）
    pub(super) control_shadow: ColorRgba,
    pub(super) danger_text: ColorRgba,
    /// 選中列與選中分段上的文字
    pub(super) selected_text: ColorRgba,
    /// 強調色按鈕上的文字
    pub(super) accent_text: ColorRgba,
    /// 連結與可點的次要文字（高對比為 `COLOR_HOTLIGHT`）
    pub(super) link_text: ColorRgba,
    /// 停用項目的文字與外框（高對比為 `COLOR_GRAYTEXT`）
    pub(super) disabled_text: ColorRgba,
    /// 開關圓鈕
    pub(super) knob: ColorRgba,
    /// 安裝同意面板底色
    pub(super) sheet_bg: ColorRgba,
    /// 縮圖骨架的底色：小工具卡片本身的表面色（淡入時底色不變，不會亮→暗閃一下，`FP-15`）
    pub(super) thumb_surface: ColorRgba,
    /// 系統高對比：只用系統色、實線邊框、不畫半透明與陰影，選取狀態另加外框
    pub(super) high_contrast: bool,
}

/// Windows 高對比主題的系統色（`GetSysColor`）。管理中心在高對比模式只使用這幾個顏色。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HighContrastPalette {
    /// `COLOR_WINDOW`：背景
    pub window: ColorRgba,
    /// `COLOR_WINDOWTEXT`：文字與邊框
    pub window_text: ColorRgba,
    /// `COLOR_HIGHLIGHT`：選取底色與強調按鈕
    pub highlight: ColorRgba,
    /// `COLOR_HIGHLIGHTTEXT`：選取底色上的文字
    pub highlight_text: ColorRgba,
    /// `COLOR_GRAYTEXT`：停用的項目
    pub gray_text: ColorRgba,
    /// `COLOR_BTNTEXT`：按鈕文字
    pub button_text: ColorRgba,
    /// `COLOR_HOTLIGHT`：連結
    pub hot_light: ColorRgba,
}

impl HighContrastPalette {
    /// Windows 內建「高對比黑」（Aquatic 以前的 High Contrast Black）的系統色，供預覽與測試使用。
    #[must_use]
    pub const fn high_contrast_black() -> Self {
        Self {
            window: rgb8(0x00, 0x00, 0x00),
            window_text: rgb8(0xFF, 0xFF, 0xFF),
            highlight: rgb8(0x1A, 0xEB, 0xFF),
            highlight_text: rgb8(0x00, 0x00, 0x00),
            gray_text: rgb8(0x3F, 0xF2, 0x3F),
            button_text: rgb8(0xFF, 0xFF, 0xFF),
            hot_light: rgb8(0xFF, 0xFF, 0x00),
        }
    }

    /// Windows 內建「高對比白」的系統色，供預覽與測試使用。
    #[must_use]
    pub const fn high_contrast_white() -> Self {
        Self {
            window: rgb8(0xFF, 0xFF, 0xFF),
            window_text: rgb8(0x00, 0x00, 0x00),
            highlight: rgb8(0x37, 0x00, 0x6E),
            highlight_text: rgb8(0xFF, 0xFF, 0xFF),
            gray_text: rgb8(0x60, 0x00, 0x00),
            button_text: rgb8(0x00, 0x00, 0x00),
            hot_light: rgb8(0x00, 0x00, 0x9F),
        }
    }

    /// 讀取目前 Windows 的系統色。
    #[must_use]
    pub fn from_system() -> Self {
        let read = |index: SYS_COLOR_INDEX| {
            // SAFETY: `GetSysColor` 只讀取系統色表，任何索引都安全（無效索引回傳 0）。
            let value = unsafe { GetSysColor(index) };
            colorref_to_rgba(value)
        };
        Self {
            window: read(COLOR_WINDOW),
            window_text: read(COLOR_WINDOWTEXT),
            highlight: read(COLOR_HIGHLIGHT),
            highlight_text: read(COLOR_HIGHLIGHTTEXT),
            gray_text: read(COLOR_GRAYTEXT),
            button_text: read(COLOR_BTNTEXT),
            hot_light: read(COLOR_HOTLIGHT),
        }
    }
}

/// 8 位元 RGB 轉成不透明的 [`ColorRgba`]。
const fn rgb8(r: u8, g: u8, b: u8) -> ColorRgba {
    ColorRgba::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0)
}

/// `GetSysColor` 回傳的 `0x00BBGGRR` 轉成不透明的 [`ColorRgba`]。
pub(super) fn colorref_to_rgba(value: u32) -> ColorRgba {
    let [r, g, b, _] = value.to_le_bytes();
    rgb8(r, g, b)
}

/// 強調色的懸停版本：淺色底往深壓、深色底往亮提，維持與靜止狀態可區分的亮度差。
const fn accent_hover_for(accent: ColorRgba, light: bool) -> ColorRgba {
    if light {
        ColorRgba::new(accent.r * 0.85, accent.g * 0.88, accent.b * 0.92, accent.a)
    } else {
        ColorRgba::new(
            accent.r + (1.0 - accent.r) * 0.12,
            accent.g + (1.0 - accent.g) * 0.12,
            accent.b + (1.0 - accent.b) * 0.12,
            accent.a,
        )
    }
}

impl ManagerColors {
    /// 系統高對比：所有顏色都來自系統色，全部不透明；玻璃圖層（柔光與邊緣陰影）停用。
    pub(super) const fn high_contrast(p: &HighContrastPalette) -> Self {
        Self {
            window_bg: p.window,
            sidebar_bg: p.window,
            card_bg: p.window,
            card_border: p.window_text,
            hairline: p.window_text,
            separator: p.window_text,
            surface_top_sheen: ColorRgba::new(0.0, 0.0, 0.0, 0.0),
            surface_edge_shadow: ColorRgba::new(0.0, 0.0, 0.0, 0.0),
            text_primary: p.window_text,
            text_secondary: p.window_text,
            text_muted: p.window_text,
            pill_selected: p.highlight,
            seg_track: p.window,
            seg_thumb: p.highlight,
            toggle_off: p.window,
            toggle_on: p.highlight,
            knob_on: p.window_text,
            status_on: p.highlight,
            accent_border: None,
            system_accent: false,
            accent: p.highlight,
            accent_hover: p.highlight,
            accent_ui: p.highlight,
            control_bg: p.window,
            control_hover: p.window,
            button_top_highlight: ColorRgba::new(1.0, 1.0, 1.0, 0.0),
            control_border: p.button_text,
            control_shadow: ColorRgba::new(0.0, 0.0, 0.0, 0.0),
            danger_text: p.window_text,
            selected_text: p.highlight_text,
            accent_text: p.highlight_text,
            link_text: p.hot_light,
            disabled_text: p.gray_text,
            knob: p.window_text,
            sheet_bg: p.window,
            thumb_surface: p.window,
            high_contrast: true,
        }
    }

    /// 依實際主題選擇配色；高對比主題使用 `palette` 的系統色。
    pub(super) fn resolve(theme: ThemeMode, material: bool, palette: &HighContrastPalette) -> Self {
        if matches!(theme, ThemeMode::HighContrast) {
            Self::high_contrast(palette)
        } else {
            Self::for_theme(theme, material)
        }
    }

    /// 彩色圖示方塊上的白色線條圖示；高對比時圖示方塊改為底色，線條用文字色。
    pub(super) const fn badge_glyph(&self) -> ColorRgba {
        if self.high_contrast {
            self.text_primary
        } else {
            ColorRgba::new(1.0, 1.0, 1.0, 0.96)
        }
    }

    /// 群組卡片的不透明底色（卡片半透明底疊在視窗底色上的結果；縮圖徽章的鏤空圈用）。
    pub(super) fn card_bg_opaque(&self) -> ColorRgba {
        let base = self.window_bg;
        let over = self.card_bg;
        let a = over.a.clamp(0.0, 1.0);
        ColorRgba::new(
            base.r * (1.0 - a) + over.r * a,
            base.g * (1.0 - a) + over.g * a,
            base.b * (1.0 - a) + over.b * a,
            1.0,
        )
    }

    /// 停用中的控制項配色：文字、外框與選取滑塊都改用停用色（高對比不能靠半透明表示停用）。
    pub(super) fn disabled_controls(&self) -> Self {
        Self {
            text_primary: self.disabled_text,
            selected_text: self.disabled_text,
            control_border: self.disabled_text,
            hairline: self.disabled_text,
            separator: self.disabled_text,
            seg_thumb: self.window_bg,
            seg_track: self.window_bg,
            ..*self
        }
    }

    /// 依主題配色並套用目前生效的強調色（`FP-23`）。
    ///
    /// DeskKit 藍（使用者選擇，或讀不到 Windows 強調色）時原樣使用調校過的主題配色；只有真正的
    /// Windows 強調色才經過對比度守門。結果依 (主題, 材質, 偏好版本) 快取，不在每次繪製時重算。
    pub(super) fn for_theme(theme: ThemeMode, material: bool) -> Self {
        let generation = deskkit_common::system_prefs::generation();
        let key = (theme, material, generation);
        if let Some(hit) = COLORS_CACHE.with(|c| c.get().filter(|(k, _)| *k == key)) {
            return hit.1;
        }
        let dark = !matches!(theme, ThemeMode::Light);
        let colors = Self::base_for_theme(theme, material)
            .with_system_accent(deskkit_common::system_prefs::system_accent_for(dark));
        COLORS_CACHE.with(|c| c.set(Some((key, colors))));
        colors
    }

    /// 有 Windows 強調色時套用 [`Self::with_accent`]；`None`（DeskKit 藍）時原樣回傳。
    pub(super) fn with_system_accent(self, system: Option<ColorRgba>) -> Self {
        system.map_or(self, |accent| self.with_accent(accent))
    }

    /// 以 Windows 強調色覆寫所有互動強調色（主要按鈕、選取列、開關、焦點環、連結），並通過對比度
    /// 守門：填色上的文字至少 4.5:1、開關圓鈕對軌道至少 3:1、外框對卡片至少 3:1、連結至少 4.5:1。
    fn with_accent(self, base: ColorRgba) -> Self {
        use deskkit_common::system_prefs::{MIN_UI_CONTRAST, ensure_translucent_contrast};
        let card = self.card_bg_opaque();
        let set = deskkit_common::system_prefs::derive_accent_set(base, card);
        // 焦點環以 90% 畫出：以實際疊在卡片上的顏色守門
        let ring = ensure_translucent_contrast(
            set.ui,
            super::focus_ring::RING_ALPHA,
            card,
            MIN_UI_CONTRAST,
        );
        let border = if self.high_contrast {
            None
        } else if matches!(self.window_bg, c if c.r > 0.5) {
            Some(ColorRgba::new(0.0, 0.0, 0.0, 0.14))
        } else {
            Some(ColorRgba::new(1.0, 1.0, 1.0, 0.18))
        };
        Self {
            pill_selected: set.fill,
            accent: set.fill,
            accent_hover: set.fill_hover,
            accent_text: set.on_fill,
            selected_text: set.on_fill,
            toggle_on: set.fill,
            knob_on: set.knob,
            accent_ui: ring,
            link_text: set.link,
            accent_border: border.filter(|_| set.fill_needs_border),
            system_accent: !self.high_contrast,
            ..self
        }
    }

    /// 依主題選色：玻璃圖層（`card_bg`／`card_border`／柔光／邊緣陰影／`separator`）與語意色
    /// 全部取自 [`crate::theme::ThemePalette`]——與桌面小工具卡片同一來源（`DESIGN_SYSTEM` §13）。
    /// 視窗與側邊欄底色是管理中心專有的版面色，維持不透明；控制項的幾何色（軌道、圓鈕等）
    /// 沿用調校過的灰階，避免語意色被拿去當控制項底色。
    pub(super) fn base_for_theme(theme: ThemeMode, material: bool) -> Self {
        let light = matches!(theme, ThemeMode::Light);
        let pal = crate::theme::ThemePalette::for_mode(if light {
            ThemeMode::Light
        } else {
            // 桌布著色與高對比主題在管理中心一律以深色版呈現
            ThemeMode::Dark
        });
        if light {
            // 與 macOS 相同：內容區不透明，只有側邊欄透出後方內容
            // 淺色側邊欄不透出後方內容：深色桌面會把它染灰
            let _ = material;
            let sb_alpha = 1.0;
            Self {
                window_bg: ColorRgba::new(0.957, 0.957, 0.965, 1.0),
                sidebar_bg: ColorRgba::new(0.922, 0.922, 0.933, sb_alpha),
                card_bg: pal.surface_bg,
                card_border: pal.surface_border,
                hairline: pal.separator,
                separator: pal.separator,
                surface_top_sheen: pal.surface_top_sheen,
                surface_edge_shadow: pal.surface_edge_shadow,
                text_primary: pal.text_primary,
                text_secondary: pal.text_secondary,
                text_muted: pal.text_tertiary,
                pill_selected: pal.accent,
                seg_track: ColorRgba::new(0.0, 0.0, 0.0, 0.065),
                seg_thumb: ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                toggle_off: ColorRgba::new(0.0, 0.0, 0.0, 0.11),
                toggle_on: pal.success,
                knob_on: ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                status_on: pal.success,
                accent_border: None,
                system_accent: false,
                accent: pal.accent,
                accent_hover: accent_hover_for(pal.accent, true),
                accent_ui: pal.accent,
                control_bg: ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                control_hover: ColorRgba::new(0.965, 0.965, 0.965, 1.0),
                button_top_highlight: ColorRgba::new(1.0, 1.0, 1.0, 0.50),
                control_border: ColorRgba::new(0.0, 0.0, 0.0, 0.11),
                control_shadow: ColorRgba::new(0.0, 0.0, 0.0, 0.10),
                danger_text: pal.resolve_text_semantic(SemanticColor::Danger),
                selected_text: SELECTED_ROW_TEXT,
                accent_text: ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                link_text: ColorRgba::new(0.0, 0.40, 0.85, 1.0),
                disabled_text: ColorRgba::new(0.5, 0.5, 0.5, 1.0),
                knob: ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                sheet_bg: ColorRgba::new(0.972, 0.972, 0.972, 1.0),
                thumb_surface: pal.surface_bg_fallback,
                high_contrast: false,
            }
        } else {
            let sb_alpha = if material { 0.80 } else { 1.0 };
            Self {
                window_bg: ColorRgba::new(0.118, 0.118, 0.125, 1.0),
                sidebar_bg: ColorRgba::new(0.176, 0.176, 0.188, sb_alpha),
                card_bg: pal.surface_bg,
                card_border: pal.surface_border,
                hairline: pal.separator,
                separator: pal.separator,
                surface_top_sheen: pal.surface_top_sheen,
                surface_edge_shadow: pal.surface_edge_shadow,
                text_primary: pal.text_primary,
                text_secondary: pal.text_secondary,
                text_muted: pal.text_tertiary,
                pill_selected: pal.accent,
                seg_track: ColorRgba::new(1.0, 1.0, 1.0, 0.08),
                seg_thumb: ColorRgba::new(1.0, 1.0, 1.0, 0.20),
                toggle_off: ColorRgba::new(1.0, 1.0, 1.0, 0.16),
                toggle_on: pal.success,
                knob_on: ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                status_on: pal.success,
                accent_border: None,
                system_accent: false,
                accent: pal.accent,
                accent_hover: accent_hover_for(pal.accent, false),
                accent_ui: pal.accent,
                control_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.10),
                control_hover: ColorRgba::new(1.0, 1.0, 1.0, 0.16),
                button_top_highlight: ColorRgba::new(1.0, 1.0, 1.0, 0.14),
                control_border: ColorRgba::new(1.0, 1.0, 1.0, 0.04),
                control_shadow: ColorRgba::new(0.0, 0.0, 0.0, 0.0),
                danger_text: pal.danger,
                selected_text: SELECTED_ROW_TEXT,
                accent_text: ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                link_text: ColorRgba::new(0.25, 0.62, 1.0, 1.0),
                disabled_text: ColorRgba::new(0.5, 0.5, 0.5, 1.0),
                knob: ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                sheet_bg: ColorRgba::new(0.172, 0.172, 0.184, 1.0),
                thumb_surface: pal.surface_bg_fallback,
                high_contrast: false,
            }
        }
    }
}

/// [`ManagerColors::for_theme`] 快取的鍵：(主題, 材質, 系統偏好版本)。
type ColorsKey = (ThemeMode, bool, u64);

thread_local! {
    /// [`ManagerColors::for_theme`] 的單格快取。
    static COLORS_CACHE: std::cell::Cell<Option<(ColorsKey, ManagerColors)>> =
        const { std::cell::Cell::new(None) };
}
