//! macOS Sonoma / Sequoia 風格淺色 / 深色 / 桌布取色（Tinted）/ 高對比無障礙（HighContrast）視覺調色盤。
//!
//! 色彩數值對齊 Apple Human Interface Guidelines（macOS System Colors）。材質為「霧面絲緞玻璃」：
//! 沒有任何頂部鏡面柔光或按鈕亮線，層次只靠均勻髮絲邊框、環境投影與明度階層。

#![forbid(unsafe_code)]

use deskkit_common::design::{DARK_TEXT_SECONDARY_MIN_ALPHA, DARK_TEXT_TERTIARY_MIN_ALPHA};
use deskkit_common::tone::BorderStrength;
use deskkit_common::{ColorRgba, Hue, SemanticColor, ThemeMode, WidgetToneConfig, hsl_to_rgba};

use crate::manager_center::HighContrastPalette;

/// [`Hue`] 的實際色值，順序與 [`Hue::ALL`] 相同。
///
/// 同一組內以色相與明度一起拉開；對卡面至少 3:1，並與警戒橘、危險紅保持距離（見測試）。
type HueSet = [ColorRgba; Hue::ALL.len()];

const fn rgb(r: f32, g: f32, b: f32) -> ColorRgba {
    ColorRgba::new(r, g, b, 1.0)
}

/// 深色卡面。
const HUES_DARK: HueSet = [
    rgb(0.346, 0.751, 0.992),
    rgb(0.320, 0.869, 0.926),
    rgb(0.420, 0.473, 0.978),
    rgb(0.714, 0.624, 0.999),
    rgb(0.996, 0.454, 0.700),
    rgb(0.312, 0.769, 0.353),
    rgb(0.775, 0.844, 0.250),
    rgb(0.646, 0.561, 0.408),
    rgb(0.860, 0.870, 0.892),
];
/// 淺色卡面。
const HUES_LIGHT: HueSet = [
    rgb(0.028, 0.564, 0.807),
    rgb(0.004, 0.537, 0.581),
    rgb(0.282, 0.291, 0.844),
    rgb(0.554, 0.384, 0.928),
    rgb(0.871, 0.191, 0.549),
    rgb(0.152, 0.600, 0.213),
    rgb(0.490, 0.537, 0.088),
    rgb(0.480, 0.399, 0.250),
    rgb(0.197, 0.209, 0.234),
];
/// 著色後偏亮、改用深色字的卡面。
const HUES_DARK_INK: HueSet = [
    rgb(0.013, 0.472, 0.679),
    rgb(0.000, 0.375, 0.407),
    rgb(0.215, 0.220, 0.675),
    rgb(0.469, 0.319, 0.795),
    rgb(0.694, 0.168, 0.439),
    rgb(0.117, 0.466, 0.163),
    rgb(0.368, 0.404, 0.096),
    rgb(0.356, 0.292, 0.174),
    rgb(0.139, 0.151, 0.174),
];
/// 桌布著色卡面（粉彩）。
const HUES_TINTED: HueSet = [
    rgb(0.572, 0.830, 0.999),
    rgb(0.574, 0.940, 0.982),
    rgb(0.577, 0.640, 0.989),
    rgb(0.781, 0.722, 0.996),
    rgb(0.997, 0.646, 0.789),
    rgb(0.563, 0.869, 0.572),
    rgb(0.867, 0.924, 0.552),
    rgb(0.732, 0.660, 0.531),
    rgb(0.700, 0.700, 0.710),
];

/// 漲跌、狀態文字的顏色：桌布讓顏色看不清楚時，數字改用一般字色，只有 ▲▼ 留著顏色。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StatusInk {
    /// 整段文字
    pub figure: ColorRgba,
    /// 開頭的 ▲▼
    pub glyph: ColorRgba,
}

/// 通透卡片上一塊內容後方的顏色，以及沒有隨它調整過的強調色。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AccentPlace {
    /// 後方桌布的平均色
    pub under: ColorRgba,
    /// 原本的強調色
    pub accent: ColorRgba,
    /// 次要或第三層文字換成上幾層的濃度（`0` 為沒有換）
    pub raised: u8,
    /// 換過濃度的是第三層文字：改用較細的字分出主次
    pub thin: bool,
    /// 只有細線的磚加濃後的底色；`None` 為平常的淡色底
    pub fill: Option<ColorRgba>,
}

impl AccentPlace {
    pub(crate) const fn new(under: ColorRgba, accent: ColorRgba) -> Self {
        Self {
            under,
            accent,
            raised: 0,
            thin: false,
            fill: None,
        }
    }
}

/// 小工具卡片調色盤（涵蓋霧面玻璃材質、髮絲邊框、按鈕三態與全語意色彩）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ThemePalette {
    /// 卡片材質著色層（疊於自模糊桌布之上，決定玻璃的明度與通透度）
    pub surface_bg: ColorRgba,
    /// 無桌布降級時的近不透明基底
    pub surface_bg_fallback: ColorRgba,
    /// 四周均勻的低對比髮絲邊框
    pub surface_border: ColorRgba,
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
    /// 第三層次要文字色（Apple tertiaryLabel，用於弱化輔助標註）
    pub text_tertiary: ColorRgba,
    /// 中性軌道色（進度條底軌；Quiet Glass 規格：統一使用中性白 `rgba(255,255,255,0.12)`，
    /// 圓環底軌不再以語意色同色系染軌）
    pub gauge_track: ColorRgba,
    /// 強調色（Apple System Blue）
    pub accent: ColorRgba,
    /// 正常 / 良好（Apple System Green）
    pub success: ColorRgba,
    /// 警戒（Apple System Orange）
    pub warning: ColorRgba,
    /// 高負載 / 危險（Apple System Red）
    pub danger: ColorRgba,
    /// 紫色（Apple System Purple）
    pub purple: ColorRgba,
    /// 珊瑚／陶土色
    pub coral: ColorRgba,
    /// 藍綠色
    pub teal: ColorRgba,
    /// 分類用的具名色相（順序與 [`Hue::ALL`] 相同）
    pub hues: HueSet,
    /// 水藍（降雨與濕度）；圖示與小字共用同一色，不受強調色影響
    pub water: ColorRgba,
    /// 是否為系統高對比模式（進度條改以實線外框軌道取代雙飽和實心色）
    pub high_contrast: bool,
    /// 透明玻璃的程度（`1.0` 完全透明；毛玻璃、不透明與高對比為 `0.0`），見 [`crate::glass`]
    pub clear: f32,
    /// 走勢圖輔助線；`None` 時由分隔線推算
    pub chart_grid: Option<ColorRgba>,
    /// 通透卡片上成功、警告、危險文字的顏色；`None` 時由 [`Self::resolve_text_semantic`] 推算
    pub status: Option<[StatusInk; 3]>,
    /// 通透卡片上強調色控制項所在的位置；其他卡片為 `None`
    pub place: Option<AccentPlace>,
    /// 小圓鈕等浮起元件底下的影子顏色（不透明度由各元件決定）
    pub shade: ColorRgba,
    /// 卡片是一張便條紙：淡色紙配深色字；深色主題的紙稍深（`Some(true)`）
    pub paper: Option<bool>,
    /// 高對比時畫在強調色色塊上的文字與圖示（系統的選取文字色）；其他主題為 `None`，見 [`Self::solid_ink`]
    pub on_accent: Option<ColorRgba>,
}

impl ThemePalette {
    /// 強調色的底上面的文字與圖示：高對比用系統的選取文字色；其他主題用白色，強調色很亮時改用黑色。
    pub(crate) fn on_accent_tile(self) -> Self {
        let accent = self.accent;
        let bright = 0.299 * accent.r + 0.587 * accent.g + 0.114 * accent.b > 0.62;
        let v = if bright { 0.0 } else { 1.0 };
        let paired = self.solid_ink(SemanticColor::Accent);
        let ink = |a: f32| paired.unwrap_or(ColorRgba::new(v, v, v, a));
        Self {
            text_primary: ink(1.0),
            text_secondary: ink(0.92),
            text_tertiary: ink(0.80),
            place: None,
            ..self
        }
    }

    /// 透明卡片上強調色的底與上面的字：整張卡片同一種藍，不隨每一塊後方的桌布變；
    /// 白字不夠清楚的顏色稍微加深。
    pub(crate) fn accent_fill(self) -> Self {
        /// 次要文字是半透明的白，留一點餘裕
        const LEAST: f32 = 5.0;
        let mut out = self.on_accent_tile();
        if out.high_contrast || out.text_primary.r < 0.5 {
            return out;
        }
        for _ in 0..40 {
            if contrast_of(1.0, relative_luminance(out.accent)) >= LEAST {
                break;
            }
            for part in [&mut out.accent.r, &mut out.accent.g, &mut out.accent.b] {
                *part *= 0.97;
            }
        }
        out
    }

    /// 便條紙上的配色：不管主題，一律是深色字；次要文字比一般淺色卡片濃，在有顏色的紙上才看得清楚。
    pub(crate) fn on_paper(dark_theme: bool) -> Self {
        let light = Self::for_mode(ThemeMode::Light);
        Self {
            text_secondary: ColorRgba::new(0.16, 0.15, 0.18, 0.84),
            text_tertiary: ColorRgba::new(0.18, 0.17, 0.20, 0.74),
            button_bg: ColorRgba::new(0.0, 0.0, 0.0, 0.07),
            button_hover_bg: ColorRgba::new(0.0, 0.0, 0.0, 0.13),
            button_pressed_bg: ColorRgba::new(0.0, 0.0, 0.0, 0.20),
            separator: ColorRgba::new(0.0, 0.0, 0.0, 0.12),
            paper: Some(dark_theme),
            ..light
        }
    }

    /// 依主題模式回傳預設調色盤。
    #[must_use]
    pub(crate) const fn for_mode(mode: ThemeMode) -> Self {
        Self::for_mode_with_tint(mode, None)
    }

    /// 依主題模式與選配桌布主色調（供 `ThemeMode::Tinted` 動態取色）產出調色盤。
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub(crate) const fn for_mode_with_tint(
        mode: ThemeMode,
        wallpaper_tint: Option<ColorRgba>,
    ) -> Self {
        const CLEAR: ColorRgba = ColorRgba::new(0.0, 0.0, 0.0, 0.0);
        match mode {
            ThemeMode::Light => Self {
                // Apple 毛玻璃預設通透度（0.86）：自模糊桌布柔和透色，同時保持深色文字高對比
                surface_bg: ColorRgba::new(0.985, 0.988, 0.995, 0.86),
                surface_bg_fallback: ColorRgba::new(0.965, 0.968, 0.978, 0.90),
                surface_border: ColorRgba::new(0.0, 0.0, 0.0, 0.07),
                surface_edge_shadow: ColorRgba::new(0.0, 0.0, 0.0, 0.05),
                shadow_alpha: 0.18,

                separator: ColorRgba::new(0.235, 0.235, 0.263, 0.14),
                button_bg: ColorRgba::new(0.46, 0.46, 0.50, 0.12),
                button_hover_bg: ColorRgba::new(0.46, 0.46, 0.50, 0.22),
                button_pressed_bg: ColorRgba::new(0.46, 0.46, 0.50, 0.32),
                button_border: CLEAR,
                text_primary: ColorRgba::new(0.0, 0.0, 0.0, 0.88),
                text_secondary: ColorRgba::new(0.235, 0.235, 0.263, 0.78),
                text_tertiary: ColorRgba::new(0.235, 0.235, 0.263, 0.52),
                gauge_track: ColorRgba::new(0.46, 0.46, 0.50, 0.16),
                accent: ColorRgba::new(0.0, 0.478, 1.0, 1.0),
                success: ColorRgba::new(0.204, 0.78, 0.349, 1.0),
                warning: ColorRgba::new(1.0, 0.584, 0.0, 1.0),
                danger: ColorRgba::new(1.0, 0.231, 0.188, 1.0),
                purple: ColorRgba::new(0.686, 0.322, 0.871, 1.0),
                coral: ColorRgba::new(0.82, 0.42, 0.29, 1.0),
                teal: ColorRgba::new(0.06, 0.56, 0.46, 1.0),
                hues: HUES_LIGHT,
                water: ColorRgba::new(0.0, 0.40, 0.80, 1.0),
                high_contrast: false,
                clear: 0.0,
                chart_grid: None,
                status: None,
                place: None,
                shade: ColorRgba::new(0.0, 0.0, 0.0, 1.0),
                paper: None,
                on_accent: None,
            },
            ThemeMode::Dark => Self {
                // Quiet Glass 深色玻璃：--surface-glass rgba(24, 26, 34, 0.52)，
                // 搭配均勻髮絲邊框與 0 8px 32px rgba(0,0,0,0.24) 投影
                surface_bg: ColorRgba::new(0.094, 0.102, 0.133, 0.52),
                surface_bg_fallback: ColorRgba::new(0.094, 0.102, 0.133, 0.86),
                surface_border: ColorRgba::new(1.0, 1.0, 1.0, 0.09),
                surface_edge_shadow: ColorRgba::new(0.0, 0.0, 0.0, 0.36),
                shadow_alpha: 0.24,

                separator: ColorRgba::new(1.0, 1.0, 1.0, 0.11),
                // --surface-elevated rgba(255,255,255,0.08)；Hover 0.14
                button_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.08),
                button_hover_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.14),
                button_pressed_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.22),
                button_border: CLEAR,
                // 純白三級文字階層 96% / 70% / 50%（下限見 `deskkit_common::design`）
                text_primary: ColorRgba::new(1.0, 1.0, 1.0, 0.96),
                text_secondary: ColorRgba::new(1.0, 1.0, 1.0, 0.70),
                text_tertiary: ColorRgba::new(1.0, 1.0, 1.0, 0.50),
                // --track-neutral rgba(255,255,255,0.12)
                gauge_track: ColorRgba::new(1.0, 1.0, 1.0, 0.12),
                accent: ColorRgba::new(0.039, 0.518, 1.0, 1.0),
                success: ColorRgba::new(0.188, 0.82, 0.345, 1.0),
                warning: ColorRgba::new(1.0, 0.624, 0.039, 1.0),
                danger: ColorRgba::new(1.0, 0.271, 0.227, 1.0),
                purple: ColorRgba::new(0.749, 0.353, 0.949, 1.0),
                coral: ColorRgba::new(0.851, 0.467, 0.341, 1.0),
                teal: ColorRgba::new(0.29, 0.64, 0.53, 1.0),
                hues: HUES_DARK,
                water: ColorRgba::new(0.36, 0.69, 1.0, 1.0),
                high_contrast: false,
                clear: 0.0,
                chart_grid: None,
                status: None,
                place: None,
                shade: ColorRgba::new(0.0, 0.0, 0.0, 1.0),
                paper: None,
                on_accent: None,
            },
            ThemeMode::Tinted => {
                let (bg_r, bg_g, bg_b) = match wallpaper_tint {
                    Some(c) => (c.r * 0.35 + 0.08, c.g * 0.35 + 0.08, c.b * 0.35 + 0.10),
                    None => (0.13, 0.145, 0.19),
                };
                Self {
                    surface_bg: ColorRgba::new(bg_r, bg_g, bg_b, 0.50),
                    surface_bg_fallback: ColorRgba::new(bg_r, bg_g, bg_b, 0.90),
                    surface_border: ColorRgba::new(1.0, 1.0, 1.0, 0.09),
                    surface_edge_shadow: ColorRgba::new(0.0, 0.0, 0.0, 0.26),
                    shadow_alpha: 0.24,

                    separator: ColorRgba::new(1.0, 1.0, 1.0, 0.11),
                    button_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.08),
                    button_hover_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.14),
                    button_pressed_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.22),
                    button_border: CLEAR,
                    text_primary: ColorRgba::new(1.0, 1.0, 1.0, 0.95),
                    text_secondary: ColorRgba::new(1.0, 1.0, 1.0, 0.70),
                    text_tertiary: ColorRgba::new(1.0, 1.0, 1.0, 0.50),
                    gauge_track: ColorRgba::new(1.0, 1.0, 1.0, 0.12),
                    accent: ColorRgba::new(0.95, 0.96, 0.99, 0.95),
                    success: ColorRgba::new(0.80, 0.96, 0.85, 0.94),
                    warning: ColorRgba::new(0.99, 0.90, 0.72, 0.94),
                    danger: ColorRgba::new(0.99, 0.76, 0.76, 0.94),
                    purple: ColorRgba::new(0.90, 0.80, 0.99, 0.94),
                    coral: ColorRgba::new(0.99, 0.82, 0.74, 0.94),
                    teal: ColorRgba::new(0.76, 0.95, 0.90, 0.94),
                    hues: HUES_TINTED,
                    water: ColorRgba::new(0.74, 0.88, 1.0, 0.94),
                    high_contrast: false,
                    clear: 0.0,
                    chart_grid: None,
                    status: None,
                    place: None,
                    shade: ColorRgba::new(0.0, 0.0, 0.0, 1.0),
                    paper: None,
                    on_accent: None,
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
    pub(crate) const fn high_contrast_from(sys: &HighContrastPalette) -> Self {
        const CLEAR: ColorRgba = ColorRgba::new(0.0, 0.0, 0.0, 0.0);
        const fn with_alpha(c: ColorRgba, a: f32) -> ColorRgba {
            ColorRgba::new(c.r, c.g, c.b, a)
        }
        Self {
            surface_bg: with_alpha(sys.window, 0.96),
            surface_bg_fallback: with_alpha(sys.window, 1.0),
            surface_border: sys.window_text,
            surface_edge_shadow: CLEAR,
            shadow_alpha: 0.0,

            separator: with_alpha(sys.window_text, 0.60),
            button_bg: sys.window,
            button_hover_bg: with_alpha(sys.highlight, 0.30),
            button_pressed_bg: with_alpha(sys.highlight, 0.55),
            button_border: sys.button_text,
            text_primary: sys.window_text,
            text_secondary: sys.window_text,
            text_tertiary: sys.window_text,
            gauge_track: sys.gray_text,
            accent: sys.highlight,
            success: sys.highlight,
            warning: sys.hot_light,
            danger: sys.hot_light,
            purple: sys.highlight,
            coral: sys.highlight,
            teal: sys.highlight,
            hues: [sys.highlight; Hue::ALL.len()],
            water: sys.highlight,
            high_contrast: true,
            clear: 0.0,
            chart_grid: None,
            status: None,
            place: None,
            shade: ColorRgba::new(0.0, 0.0, 0.0, 1.0),
            paper: None,
            on_accent: Some(sys.highlight_text),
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
            SemanticColor::Coral => self.coral,
            SemanticColor::Teal => self.teal,
            SemanticColor::Hue(hue) => self.hues[hue as usize],
            SemanticColor::Water => self.water,
        }
    }

    /// 高對比時，畫在 `fill` 色塊上的文字與圖示顏色；其他主題為 `None`（用白色）。
    ///
    /// Windows 只替選取色定義了成對的文字色；警戒色與前景色保證在視窗底色上看得清楚，因此反過來用底色。
    pub(crate) fn solid_ink(self, fill: SemanticColor) -> Option<ColorRgba> {
        self.on_accent.map(|ink| match fill {
            SemanticColor::Primary
            | SemanticColor::Secondary
            | SemanticColor::Tertiary
            | SemanticColor::Warning
            | SemanticColor::Danger => self.surface_bg_fallback,
            _ => ink,
        })
    }

    /// 通透卡片上這個顏色的文字怎麼畫；其他卡片與顏色為 `None`。
    pub(crate) fn status_ink(self, semantic: SemanticColor) -> Option<StatusInk> {
        let at = match semantic {
            SemanticColor::Success => 0,
            SemanticColor::Warning => 1,
            SemanticColor::Danger => 2,
            _ => return None,
        };
        self.status.map(|all| all[at])
    }

    /// 語意色用於「文字」時的實際色彩。
    ///
    /// 淺色卡面上，系統綠／橘／紅當小字只有約 2.2:1 的對比，比照 Apple 的無障礙版本
    /// （#248A3D、約 #9E5A00、#D70015）壓暗；圓環、進度條等圖形與走勢圖的填色仍用 [`Self::resolve_semantic`] 的亮色。
    /// 深色卡面、高對比與文字為淺色的著色卡面不變。
    #[must_use]
    pub fn resolve_text_semantic(self, semantic: SemanticColor) -> ColorRgba {
        if let Some(status) = self.status_ink(semantic) {
            return status.figure;
        }
        let base = self.resolve_semantic(semantic);
        if self.high_contrast || !self.has_dark_ink() {
            return base;
        }
        let (r, g, b) = match semantic {
            SemanticColor::Success => (0.70, 0.70, 0.70),
            // 偏棕的深橘（約 #9E5A00）：太紅會和台股上漲紅混淆
            SemanticColor::Warning => (0.62, 0.62, 0.60),
            SemanticColor::Danger => (0.84, 0.30, 0.45),
            SemanticColor::Purple => (0.78, 0.78, 0.78),
            SemanticColor::Coral | SemanticColor::Hue(_) => (0.80, 0.80, 0.80),
            SemanticColor::Teal => (0.86, 0.86, 0.86),
            _ => return base,
        };
        ColorRgba::new(base.r * r, base.g * g, base.b * b, base.a)
    }

    /// 語意色用於「走勢線」時的實際色彩：與旁邊的漲跌文字同色，同一列才不會有兩種綠。
    ///
    /// 通透卡片的狀態文字會隨桌布調整，線條不跟著變。
    #[must_use]
    pub fn resolve_line_semantic(self, semantic: SemanticColor) -> ColorRgba {
        if self.status_ink(semantic).is_some() {
            return self.resolve_semantic(semantic);
        }
        self.resolve_text_semantic(semantic)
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

        let strength = tone.effective_strength();
        let mut out = self;
        if !tone.shadow {
            out.shadow_alpha = 0.0;
            out.surface_edge_shadow.a *= 0.35;
        }
        let frost = tone.frost_factor();
        if frost < 0.999 {
            // 毛玻璃最淡時的底色不透明度；桌布著色模式的底色原本就較淡
            let low = if matches!(mode, ThemeMode::Tinted) {
                0.12
            } else {
                0.13
            };
            out.surface_bg.a = low + (out.surface_bg.a - low) * frost;
            out.surface_bg_fallback.a =
                (out.surface_bg_fallback.a * (0.28 + 0.72 * frost)).clamp(0.26, 1.0);
            out.shadow_alpha *= 0.45 + 0.55 * frost;

            // 極通透時邊框略為加深以保住輪廓（仍是四周均勻的低對比髮絲線），次要文字更清楚
            let thin = tone.thin_factor();
            if thin > 0.001 {
                out.surface_border.a = (out.surface_border.a + thin * 0.04).min(MAX_BORDER_ALPHA);
                out.text_secondary.a = out.text_secondary.a.max(0.76 + 0.12 * thin);
            }
        }
        let solid = tone.solid_factor();
        out.surface_bg.a += (1.0 - out.surface_bg.a) * solid;
        out.surface_bg_fallback.a += (1.0 - out.surface_bg_fallback.a) * solid;
        if strength > 0.001 {
            out = out.apply_tint_hue(mode, tone, strength, backdrop_luma);
        }
        // 只在使用者把卡片調得比主題預設更通透時介入；單改邊框或強調色不會讓文字明暗翻轉
        if let Some(luma) = backdrop_luma.filter(|_| out.surface_bg.a < self.surface_bg.a) {
            out = out.with_legible_ink_over(luma);
        }
        if let Some(hue) = tone.accent_hue_deg {
            out = out.apply_accent_hue(hue);
        }
        out.apply_border_strength(tone.border)
    }

    /// 卡片調得很通透、後方桌布又與主題明暗相反時（淺色卡片在暗桌布上，或深色卡片在亮桌布上），
    /// 原本的文字會讀不清楚：改用另一種明暗的文字與控制項配色。
    fn with_legible_ink_over(self, backdrop_luma: f32) -> Self {
        let back = backdrop_luma.clamp(0.0, 1.0);
        let card = mix_rgb(
            ColorRgba::new(back, back, back, 1.0),
            self.surface_bg,
            self.surface_bg.a,
        );
        // 以半透明墨色實際疊在卡面上的結果計算
        let contrast = |ink: ColorRgba| wcag_contrast_ratio(mix_rgb(card, ink, ink.a), card);
        // 白字在中灰底上看起來仍清楚，門檻較低；預設的深色卡片因此不會因亮桌布而翻轉
        let (alt, min_contrast) = if self.has_dark_ink() {
            (Self::for_mode(ThemeMode::Dark), 4.5)
        } else {
            (Self::for_mode(ThemeMode::Light), 3.0)
        };
        let current = contrast(self.text_primary);
        if current >= min_contrast || contrast(alt.text_primary) <= current {
            return self;
        }
        Self {
            text_primary: alt.text_primary,
            text_secondary: ColorRgba {
                a: alt.text_secondary.a.max(self.text_secondary.a),
                ..alt.text_secondary
            },
            text_tertiary: alt.text_tertiary,
            separator: alt.separator,
            button_bg: alt.button_bg,
            button_hover_bg: alt.button_hover_bg,
            button_pressed_bg: alt.button_pressed_bg,
            gauge_track: alt.gauge_track,
            surface_border: alt.surface_border,
            ..self
        }
    }

    /// 以使用者指定色相覆寫強調色，並確保圖形對卡面至少 3:1。
    fn apply_accent_hue(mut self, hue_deg: u16) -> Self {
        use deskkit_common::system_prefs::{MIN_UI_CONTRAST, ensure_contrast};
        let light = if self.has_dark_ink() { 0.46 } else { 0.62 };
        let card = ColorRgba {
            a: 1.0,
            ..self.surface_bg_fallback
        };
        let accent = hsl_to_rgba(f32::from(hue_deg), 0.78, light, 1.0);
        self.accent = ensure_contrast(accent, card, MIN_UI_CONTRAST);
        self
    }

    /// 依邊框強度縮放內緣邊框與外緣陰影線。
    fn apply_border_strength(mut self, border: BorderStrength) -> Self {
        let factor = border.alpha_factor();
        self.surface_border.a *= factor;
        self.surface_edge_shadow.a *= factor;
        self
    }

    /// 文字是否為深色墨（即卡面為淺色）。
    pub(crate) fn has_dark_ink(&self) -> bool {
        self.text_primary.r + self.text_primary.g + self.text_primary.b < 1.5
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
                // 淺色卡面的邊框是深色髮絲線：只往同色相的深色靠，不往白色靠
                let rim_target = if is_graphite {
                    ColorRgba::new(0.10, 0.10, 0.12, 1.0)
                } else {
                    hsl_to_rgba(hue, sat * 0.50, 0.20, 1.0)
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
                self.surface_border = mix_rgb(self.surface_border, rim_target, strength * 0.70);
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
                self.accent = mix_rgb(
                    self.accent,
                    ColorRgba::new(0.18, 0.44, 0.88, 1.0),
                    strength * 0.35,
                );
            }
            ThemeMode::Dark | ThemeMode::Tinted => {
                // 與其他色票一致：著色強度 0%→100% 單調連續混合至純白霧玻璃，不透明度仍由 opacity 滑桿獨立控制
                let bg_mix = (strength * 0.94).clamp(0.0, 0.94);
                self.surface_bg = mix_rgb(self.surface_bg, pure_white, bg_mix);
                self.surface_bg_fallback = mix_rgb(self.surface_bg_fallback, pure_white, bg_mix);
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
                    // 卡面已轉為淺色：白色邊框會變成亮邊，改用同不透明度的深色髮絲線
                    self.surface_border = ColorRgba {
                        a: self.surface_border.a,
                        ..ColorRgba::new(0.0, 0.0, 0.0, 1.0)
                    };
                    self.text_secondary = ColorRgba::new(0.14, 0.16, 0.21, 0.86);
                    self.text_tertiary = ColorRgba::new(0.18, 0.20, 0.26, 0.60);
                    self.separator = ColorRgba::new(0.14, 0.16, 0.20, 0.18);
                    self.button_bg = ColorRgba::new(0.12, 0.14, 0.19, 0.12);
                    self.button_hover_bg = ColorRgba::new(0.12, 0.14, 0.19, 0.22);
                    self.button_pressed_bg = ColorRgba::new(0.12, 0.14, 0.19, 0.32);
                    self.gauge_track = ColorRgba::new(0.18, 0.20, 0.26, 0.20);
                    self.accent = ColorRgba::new(0.0, 0.44, 0.94, 1.0);
                    self.success = ColorRgba::new(0.14, 0.64, 0.28, 1.0);
                    self.warning = ColorRgba::new(0.84, 0.45, 0.0, 1.0);
                    self.danger = ColorRgba::new(0.86, 0.16, 0.14, 1.0);
                    self.purple = ColorRgba::new(0.54, 0.24, 0.72, 1.0);
                    self.coral = ColorRgba::new(0.74, 0.34, 0.21, 1.0);
                    self.teal = ColorRgba::new(0.04, 0.48, 0.40, 1.0);
                    self.hues = HUES_DARK_INK;
                    self.water = ColorRgba::new(0.0, 0.38, 0.76, 1.0);
                } else {
                    self.text_primary = white_ink;
                    self.text_secondary = ColorRgba::new(0.92, 0.94, 0.98, 0.86);
                    self.text_tertiary = ColorRgba::new(0.92, 0.94, 0.98, 0.62);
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
    pub(crate) fn apply_sonoma_fade(self, factor: f32) -> Self {
        let t = factor.clamp(0.0, 1.0);
        if self.high_contrast || t <= 0.001 {
            return self;
        }
        let dark_ink = self.has_dark_ink();
        // 淺色卡面的灰字需要略高的下限，才能維持 4.5:1
        let secondary_floor = if dark_ink {
            0.72
        } else {
            DARK_TEXT_SECONDARY_MIN_ALPHA
        };
        let fade_to = |c: ColorRgba, alpha_mul: f32, lift: bool| -> ColorRgba {
            let luma = (c.r * 0.299 + c.g * 0.587 + c.b * 0.114).clamp(0.0, 1.0);
            // 溫潤中性灰白調（對齊 macOS Sonoma 桌布單色小工具質感）；淺色卡面的深色字不往灰白提亮
            let mono = if lift {
                (luma * 0.55 + 0.36).clamp(0.0, 1.0)
            } else {
                luma
            };
            ColorRgba::new(
                c.r + (mono - c.r) * t * 0.85,
                c.g + (mono - c.g) * t * 0.85,
                c.b + (mono - c.b) * t * 0.85,
                c.a * (1.0 - (1.0 - alpha_mul) * t),
            )
        };
        let desat = |c: ColorRgba, alpha_mul: f32| fade_to(c, alpha_mul, true);
        // 淡化可以降低次要文字的存在感，但不得低於設計下限（原本就更淡的顏色則不調高）
        let faded_text = |c: ColorRgba, alpha_mul: f32, floor: f32| -> ColorRgba {
            let out = fade_to(c, alpha_mul, !dark_ink);
            ColorRgba {
                a: out.a.max(floor.min(c.a)),
                ..out
            }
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
            place: self.place.map(|place| AccentPlace {
                accent: desat(place.accent, 0.72),
                ..place
            }),
            status: self.status.map(|all| {
                all.map(|ink| StatusInk {
                    figure: fade_to(ink.figure, 0.85, !dark_ink),
                    glyph: fade_to(ink.glyph, 0.85, !dark_ink),
                })
            }),
            text_primary: fade_to(self.text_primary, 0.78, !dark_ink),
            text_secondary: faded_text(self.text_secondary, 0.72, secondary_floor),
            text_tertiary: faded_text(self.text_tertiary, 0.68, DARK_TEXT_TERTIARY_MIN_ALPHA),
            accent: desat(self.accent, 0.72),
            success: desat(self.success, 0.72),
            warning: desat(self.warning, 0.72),
            danger: desat(self.danger, 0.74),
            purple: desat(self.purple, 0.72),
            coral: desat(self.coral, 0.72),
            teal: desat(self.teal, 0.72),
            hues: self.hues.map(|c| desat(c, 0.72)),
            water: desat(self.water, 0.72),
            ..self
        }
    }
}

/// 一般主題髮絲邊框的不透明度上限（含動態全玻璃）。
const MAX_BORDER_ALPHA: f32 = 0.10;

/// 依比例線性混合兩個色彩的 RGB（保留基底的 Alpha）。
pub(crate) fn mix_rgb(base: ColorRgba, target: ColorRgba, t: f32) -> ColorRgba {
    let t = t.clamp(0.0, 1.0);
    ColorRgba::new(
        base.r + (target.r - base.r) * t,
        base.g + (target.g - base.g) * t,
        base.b + (target.b - base.b) * t,
        base.a,
    )
}

/// 計算兩個不透明 sRGB 色彩的 WCAG 2.1 相對亮度對比度（1.0..=21.0）。
#[must_use]
pub(crate) fn wcag_contrast_ratio(a: ColorRgba, b: ColorRgba) -> f32 {
    contrast_of(relative_luminance(a), relative_luminance(b))
}

/// WCAG 2.1 相對亮度。
pub(crate) fn relative_luminance(c: ColorRgba) -> f32 {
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

/// 兩個相對亮度的對比度；與同一個底色比很多次時，底色只需要算一次亮度。
pub(crate) fn contrast_of(l1: f32, l2: f32) -> f32 {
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
        glass_pct: 0,
        frost_white: true,
        shadow: false,
        border: BorderStrength::None,
        accent_hue_deg: Some(60),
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
        for (what, fill) in [
            ("強調色", SemanticColor::Accent),
            ("警戒色", SemanticColor::Warning),
            ("今日圓點／危險色", SemanticColor::Danger),
            ("前景色", SemanticColor::Primary),
        ] {
            let ink = pal.solid_ink(fill).unwrap_or(pal.text_primary);
            let ink_cr = wcag_contrast_ratio(ink, pal.resolve_semantic(fill));
            if ink_cr < 4.5 {
                issues.push(format!(
                    "{name} {what}色塊上的文字對比度不足：{ink_cr:.2}:1 (< 4.5:1)"
                ));
            }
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
        assert_eq!(
            card.solid_ink(SemanticColor::Accent),
            Some(white.highlight_text)
        );
        let tile = card.on_accent_tile();
        assert_eq!(tile.text_primary, white.highlight_text);
        assert_eq!(tile.text_secondary, white.highlight_text);
        assert_eq!(card.solid_ink(SemanticColor::Danger), Some(white.window));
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
            glass_pct: deskkit_common::glass_from_opacity(60),
            frost_white: false,
            shadow: false,
            border: BorderStrength::None,
            accent_hue_deg: Some(60),
        };
        let hc_after = hc.apply_widget_tone(ThemeMode::HighContrast, strong);
        assert_eq!(hc_after.surface_bg, hc.surface_bg);
        assert_eq!(hc_after.accent, hc.accent);
        assert!(hc_after.high_contrast);
        assert_eq!(hc_after.surface_border, hc.surface_border);
        assert_eq!(hc_after.surface_bg_fallback, hc.surface_bg_fallback);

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
                    glass_pct: deskkit_common::glass_from_opacity(pct),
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

        // 動態全玻璃（<= 52%）略為加深髮絲邊框、次要文字補亮，高對比模式固定停用
        let liquid = ThemePalette::for_mode(ThemeMode::Dark).apply_widget_tone(
            ThemeMode::Dark,
            WidgetToneConfig {
                glass_pct: deskkit_common::glass_from_opacity(22),
                ..WidgetToneConfig::default()
            },
        );
        assert!(liquid.surface_bg.a < 0.25);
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
                    glass_pct: deskkit_common::glass_from_opacity(26),
                    ..WidgetToneConfig::default().with_swatch(1)
                },
                Some(0.65),
            );
        assert!(frost_liquid_light_bg.text_primary.r < 0.2);
        assert!(frost_liquid_light_bg.text_secondary.a >= 0.84);

        let frost_liquid_dark_bg = ThemePalette::for_mode(ThemeMode::Dark)
            .apply_widget_tone_with_backdrop(
                ThemeMode::Dark,
                WidgetToneConfig {
                    glass_pct: deskkit_common::glass_from_opacity(26),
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
                        glass_pct: deskkit_common::glass_from_opacity(55),
                        ..WidgetToneConfig::default()
                    },
                )
                .surface_bg
                .a;
            for idx in 0..deskkit_common::TINT_SWATCHES.len() {
                let t = WidgetToneConfig {
                    strength_pct: 60,
                    glass_pct: deskkit_common::glass_from_opacity(55),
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
                    glass_pct: deskkit_common::glass_from_opacity(100),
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

    /// 水藍的圖示與文字是同一色：深淺與著色卡面都至少 4.5:1，仍是藍色，高對比用系統選取色。
    #[test]
    fn water_is_a_legible_blue_in_every_theme() {
        for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::Tinted] {
            let pal = ThemePalette::for_mode(mode);
            let water = pal.resolve_text_semantic(SemanticColor::Water);
            assert_eq!(water, pal.resolve_semantic(SemanticColor::Water));
            assert!(water.b > water.g && water.g > water.r, "{mode:?}");
            for card in [pal.surface_bg_fallback, pal.surface_bg] {
                let ratio = wcag_contrast_ratio(water, card);
                assert!(ratio >= 4.5, "{mode:?}: {ratio}");
            }
        }
        let sys = HighContrastPalette::high_contrast_black();
        let pal = ThemePalette::high_contrast_from(&sys);
        assert_eq!(pal.resolve_semantic(SemanticColor::Water), sys.highlight);
    }

    /// 珊瑚與藍綠：圖形對卡面至少 3:1，淺色卡面的文字至少 4.5:1，高對比直接用系統選取色。
    #[test]
    fn coral_and_teal_stay_legible_in_every_theme() {
        let colors = [SemanticColor::Coral, SemanticColor::Teal];
        for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::Tinted] {
            let pal = ThemePalette::for_mode(mode);
            let card = pal.surface_bg_fallback;
            for color in colors {
                let ratio = wcag_contrast_ratio(pal.resolve_semantic(color), card);
                assert!(ratio >= 3.0, "{mode:?} {color:?}: {ratio}");
                let ratio = wcag_contrast_ratio(pal.resolve_text_semantic(color), card);
                assert!(ratio >= 4.5, "{mode:?} {color:?} 文字: {ratio}");
            }
        }
        for sys in [
            HighContrastPalette::high_contrast_black(),
            HighContrastPalette::high_contrast_white(),
        ] {
            let pal = ThemePalette::high_contrast_from(&sys);
            for color in colors {
                assert_eq!(pal.resolve_semantic(color), sys.highlight);
            }
        }
    }

    /// 具名色相：圖形與文字都看得清楚、彼此分得開，也不會被看成警戒橘或危險紅。
    #[test]
    fn hues_are_legible_distinct_and_never_look_like_a_warning() {
        /// 感知色差（`OKLab` 距離）
        fn distance(a: ColorRgba, b: ColorRgba) -> f32 {
            fn lab(c: ColorRgba) -> [f32; 3] {
                let lin = |v: f32| {
                    if v <= 0.040_45 {
                        v / 12.92
                    } else {
                        ((v + 0.055) / 1.055).powf(2.4)
                    }
                };
                let rgb = [lin(c.r), lin(c.g), lin(c.b)];
                let mul = |m: [[f32; 3]; 3], v: [f32; 3]| {
                    m.map(|row| row.iter().zip(v).map(|(a, b)| a * b).sum::<f32>())
                };
                let lms = mul(
                    [
                        [0.412_22, 0.536_33, 0.051_45],
                        [0.211_90, 0.680_70, 0.107_40],
                        [0.088_30, 0.281_72, 0.629_98],
                    ],
                    rgb,
                );
                mul(
                    [
                        [0.210_45, 0.793_62, -0.004_07],
                        [1.978_00, -2.428_59, 0.450_59],
                        [0.025_90, 0.782_77, -0.808_68],
                    ],
                    lms.map(f32::cbrt),
                )
            }
            let (a, b) = (lab(a), lab(b));
            a.iter()
                .zip(b)
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f32>()
                .sqrt()
        }
        assert!(Hue::ALL.iter().enumerate().all(|(at, h)| *h as usize == at));
        // 之後的服務沿用這些顏色，同一張卡片上由小工具避開
        let vendors = &deskkit_common::ai_providers::AI_PROVIDERS[..13];
        let light = ThemePalette::for_mode(ThemeMode::Light);
        let dark_ink = ThemePalette {
            hues: HUES_DARK_INK,
            accent: ColorRgba::new(0.0, 0.44, 0.94, 1.0),
            purple: ColorRgba::new(0.54, 0.24, 0.72, 1.0),
            coral: ColorRgba::new(0.74, 0.34, 0.21, 1.0),
            teal: ColorRgba::new(0.04, 0.48, 0.40, 1.0),
            warning: ColorRgba::new(0.84, 0.45, 0.0, 1.0),
            danger: ColorRgba::new(0.86, 0.16, 0.14, 1.0),
            surface_bg_fallback: ColorRgba::new(0.80, 0.83, 0.88, 1.0),
            ..light
        };
        // 粉彩的警戒色本來就淡：著色卡面的門檻較低
        for (name, pal, alarm_gap) in [
            ("light", light, 0.12),
            ("dark", ThemePalette::for_mode(ThemeMode::Dark), 0.12),
            ("dark ink", dark_ink, 0.12),
            ("tinted", ThemePalette::for_mode(ThemeMode::Tinted), 0.07),
        ] {
            let card = pal.surface_bg_fallback;
            for hue in Hue::ALL {
                let color = SemanticColor::Hue(hue);
                let shown = pal.resolve_semantic(color);
                let ratio = wcag_contrast_ratio(shown, card);
                assert!(ratio >= 3.0, "{name} {hue:?}: {ratio}");
                let ratio = wcag_contrast_ratio(pal.resolve_text_semantic(color), card);
                assert!(ratio >= 4.5, "{name} {hue:?} 文字: {ratio}");
                for alarm in [pal.warning, pal.danger] {
                    let gap = distance(shown, alarm);
                    assert!(gap >= alarm_gap, "{name} {hue:?} 太像警戒色: {gap}");
                }
            }
            for (at, a) in vendors.iter().enumerate() {
                for b in &vendors[at + 1..] {
                    let (x, y) = (pal.resolve_semantic(a.color), pal.resolve_semantic(b.color));
                    let gap = distance(x, y);
                    assert!(gap >= 0.05, "{name} {} / {}: {gap}", a.id, b.id);
                }
            }
        }
        for sys in [
            HighContrastPalette::high_contrast_black(),
            HighContrastPalette::high_contrast_white(),
        ] {
            let pal = ThemePalette::high_contrast_from(&sys);
            assert!(pal.hues.iter().all(|c| *c == sys.highlight));
        }
    }

    /// 主題 × 陰影 × 邊框 × 強調色 × 色票 × 玻璃的所有組合。
    fn all_tones() -> Vec<WidgetToneConfig> {
        let mut out = Vec::new();
        for shadow in [true, false] {
            for border in BorderStrength::ALL {
                for accent_hue_deg in [None, Some(60), Some(240)] {
                    for swatch in 0..deskkit_common::TINT_SWATCHES.len() {
                        for glass_pct in [0, 10, 20, 50, 80, 100] {
                            for strength_pct in [1, 50, 100] {
                                out.push(
                                    WidgetToneConfig {
                                        shadow,
                                        border,
                                        accent_hue_deg,
                                        glass_pct,
                                        strength_pct,
                                        ..WidgetToneConfig::default()
                                    }
                                    .with_swatch(swatch),
                                );
                            }
                        }
                    }
                }
            }
        }
        out
    }

    #[test]
    fn borders_stay_low_contrast_and_follow_the_ink_in_every_path() {
        for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Tinted] {
            let base = ThemePalette::for_mode(mode);
            assert!((0.06..=0.10).contains(&base.surface_border.a));
            for tone in all_tones() {
                for backdrop in [None, Some(0.1), Some(0.9)] {
                    let pal = base.apply_widget_tone_with_backdrop(mode, tone, backdrop);
                    let b = pal.surface_border;
                    assert!(b.a <= MAX_BORDER_ALPHA + 1e-6, "{mode:?} {tone:?}: {b:?}");
                    if tone.border == BorderStrength::None {
                        assert!(b.a.abs() < 1e-6 && pal.surface_edge_shadow.a.abs() < 1e-6);
                    }
                    if pal.has_dark_ink() {
                        let luma = b.r * 0.299 + b.g * 0.587 + b.b * 0.114;
                        assert!(luma < 0.5, "淺色卡面不得出現亮邊：{mode:?} {tone:?} {b:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn thinner_glass_leaves_the_palette_untouched() {
        let legacy: WidgetToneConfig = WidgetToneConfig {
            glass_pct: deskkit_common::glass_from_opacity(70),
            ..WidgetToneConfig::default()
        };
        for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Tinted] {
            let base = ThemePalette::for_mode(mode);
            let pal = base.apply_widget_tone(mode, legacy);
            assert_eq!(pal.accent, base.accent);
            assert_eq!(pal.surface_border, base.surface_border);
            assert_eq!(pal.surface_edge_shadow, base.surface_edge_shadow);
            assert!(pal.surface_bg.a < base.surface_bg.a);
        }
    }

    #[test]
    fn glass_scale_orders_opacity_and_shadow_is_a_switch() {
        for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Tinted] {
            let base = ThemePalette::for_mode(mode);
            let with = |glass_pct, shadow| {
                base.apply_widget_tone(
                    mode,
                    WidgetToneConfig {
                        glass_pct,
                        shadow,
                        ..WidgetToneConfig::default()
                    },
                )
            };
            let alphas = [20, 40, 60, 80, 90, 100].map(|g| with(g, true).surface_bg.a);
            assert!(alphas.is_sorted_by(|a, b| a < b), "{mode:?} {alphas:?}");
            assert!((alphas[5] - 1.0).abs() < 1e-6, "100 是不透明");
            for glass in [0, 20, 80, 100] {
                assert!(with(glass, true).shadow_alpha > 0.0);
                assert!(with(glass, false).shadow_alpha.abs() < f32::EPSILON);
            }
        }
    }

    #[test]
    fn accent_override_keeps_graphics_visible_on_the_card() {
        for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Tinted] {
            for swatch in 0..deskkit_common::TINT_SWATCHES.len() {
                for hue in (15..=360).step_by(15) {
                    let tone = WidgetToneConfig {
                        accent_hue_deg: Some(hue),
                        ..WidgetToneConfig::default()
                    }
                    .with_swatch(swatch);
                    let pal = ThemePalette::for_mode(mode).apply_widget_tone(mode, tone);
                    let ratio = wcag_contrast_ratio(pal.accent, pal.surface_bg_fallback);
                    assert!(ratio >= 2.99, "{mode:?} swatch={swatch} hue={hue}: {ratio}");
                }
            }
        }
    }

    #[test]
    fn glass_text_stays_legible_over_any_backdrop() {
        for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::Tinted] {
            let base = ThemePalette::for_mode(mode);
            for tone in all_tones().into_iter().filter(|t| !t.is_neutral()) {
                for step in 0..=20_u8 {
                    let back = f32::from(step) / 20.0;
                    let pal = base.apply_widget_tone_with_backdrop(mode, tone, Some(back));
                    if pal.surface_bg.a >= base.surface_bg.a {
                        continue;
                    }
                    let card = mix_rgb(
                        ColorRgba::new(back, back, back, 1.0),
                        pal.surface_bg,
                        pal.surface_bg.a,
                    );
                    let painted = mix_rgb(card, pal.text_primary, pal.text_primary.a);
                    let ratio = wcag_contrast_ratio(painted, card);
                    let min = if pal.has_dark_ink() { 4.0 } else { 3.0 };
                    assert!(ratio >= min, "{mode:?} {tone:?} back={back}: {ratio}");
                }
            }
            // 只改邊框不得讓文字明暗翻轉
            let border_only = WidgetToneConfig {
                border: BorderStrength::None,
                ..WidgetToneConfig::default()
            };
            for back in [0.0, 1.0] {
                let pal = base.apply_widget_tone_with_backdrop(mode, border_only, Some(back));
                assert_eq!(pal.has_dark_ink(), base.has_dark_ink(), "{mode:?} {back}");
            }
        }
    }

    #[test]
    fn faded_light_cards_keep_readable_text() {
        let pal = ThemePalette::for_mode(ThemeMode::Light).apply_sonoma_fade(1.0);
        let card = ColorRgba {
            a: 1.0,
            ..pal.surface_bg
        };
        for ink in [pal.text_primary, pal.text_secondary] {
            let ratio = wcag_contrast_ratio(mix_rgb(card, ink, ink.a), card);
            assert!(ratio >= 4.5, "{ink:?}: {ratio}");
        }
    }

    #[test]
    fn dark_text_tiers_meet_the_design_floor() {
        for mode in [ThemeMode::Dark, ThemeMode::Tinted] {
            let base = ThemePalette::for_mode(mode);
            for pal in all_tones()
                .into_iter()
                .map(|t| base.apply_widget_tone(mode, t))
                .chain([base])
            {
                for fade in [0.0, 0.5, 1.0] {
                    let faded = pal.apply_sonoma_fade(fade);
                    assert!(faded.text_secondary.a >= DARK_TEXT_SECONDARY_MIN_ALPHA);
                    assert!(faded.text_tertiary.a >= DARK_TEXT_TERTIARY_MIN_ALPHA);
                    // 主文字仍是最醒目的一級
                    assert!(faded.text_primary.a > faded.text_secondary.a.min(0.74));
                }
            }
        }
    }

    #[test]
    fn lines_match_the_text_on_light_cards_and_stay_bright_elsewhere() {
        use SemanticColor::{Accent, Danger, Success, Warning};
        let light = ThemePalette::for_mode(ThemeMode::Light);
        for color in [Success, Danger, Warning, Accent] {
            let line = light.resolve_line_semantic(color);
            assert_eq!(line, light.resolve_text_semantic(color));
            for mode in [ThemeMode::Dark, ThemeMode::HighContrast] {
                let pal = ThemePalette::for_mode(mode);
                assert_eq!(
                    pal.resolve_line_semantic(color),
                    pal.resolve_semantic(color)
                );
            }
        }
        assert_ne!(
            light.resolve_line_semantic(Success),
            light.resolve_semantic(Success)
        );
    }

    #[test]
    fn fallback_without_wallpaper_stays_readable() {
        // 沒有模糊桌布可用（含減少透明）時使用 `surface_bg_fallback`：預設與更不透明的卡片都不得變透
        for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Tinted] {
            for glass_pct in [80, 100] {
                let pal = ThemePalette::for_mode(mode).apply_widget_tone(
                    mode,
                    WidgetToneConfig {
                        glass_pct,
                        ..WidgetToneConfig::default()
                    },
                );
                let card = pal.surface_bg_fallback;
                assert!(card.a >= 0.78, "{mode:?} {glass_pct}: {}", card.a);
                assert!(wcag_contrast_ratio(pal.text_primary, card) >= 7.0);
            }
        }
    }
}
