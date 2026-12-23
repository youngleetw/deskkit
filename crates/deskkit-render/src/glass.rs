//! 通透的卡片（透明玻璃與淡的毛玻璃）怎麼保持可讀。
//!
//! 桌布直接透出來時，文字的底色就是桌布。這裡依後方桌布的明暗範圍決定：
//!
//! - 整張卡片用白字還是黑字；
//! - 每一列文字與圖形需要多深的光暈（只加到剛好足夠，桌布夠單純時完全不加）；
//! - 有意義的顏色（漲跌、降雨機率、各廠商的顏色）不改色，改由底下的襯底或光暈提供對比。

#![forbid(unsafe_code)]

use deskkit_common::{ColorRgba, ThemeMode, WidgetToneConfig};

use crate::backdrop::BackdropRange;
use crate::theme::{ThemePalette, mix_rgb, wcag_contrast_ratio};

/// 文字的目標對比（一般文字 4.5:1，另留兩成給取樣誤差與光暈邊緣）。
const MIN_TEXT: f32 = 4.5 * 1.2;
/// 圖形的目標對比（3:1，另留一成）。
const MIN_GRAPHIC: f32 = 3.0 * 1.1;
/// 光暈與襯底不透明度的上限。
const MAX_SCRIM: f32 = 0.90;
/// 銳利的桌布比統計值更亮或更暗的餘裕（明暗落差的比例）。
const DETAIL_MARGIN: f32 = 0.35;
/// 通透卡片上文字的不透明度：主、次、第三層。
const INK_ALPHA: [f32; 3] = [0.96, 0.90, 0.82];

/// 卡片底色疊在桌布上之後的樣子（文字與圖形的底）。
#[derive(Debug, Clone, Copy)]
pub(crate) struct GlassSurface {
    /// 模糊桌布的不透明度
    blur: f32,
    /// 卡片底色的灰階與不透明度
    tint: (f32, f32),
    /// 字色：`1.0` 白、`0.0` 黑
    ink: f32,
}

/// 灰階。
const fn gray(v: f32) -> ColorRgba {
    ColorRgba::new(v, v, v, 1.0)
}

/// 與這個顏色相對亮度相同的灰階。
fn gray_of(c: ColorRgba) -> f32 {
    let y = deskkit_common::system_prefs::relative_luminance(c);
    if y <= 0.003_130_8 {
        y * 12.92
    } else {
        1.055 * y.powf(1.0 / 2.4) - 0.055
    }
}

/// `color` 疊在 `lo..=hi` 灰階底色上最差的對比；底色範圍涵蓋顏色本身的亮度時為 1。
fn worst_contrast(color: ColorRgba, (lo, hi): (f32, f32)) -> f32 {
    let on = |back: f32| mix_rgb(gray(back), color, color.a);
    let (at_lo, at_hi) = (on(lo), on(hi));
    if gray_of(at_lo) > lo && gray_of(at_hi) < hi {
        return 1.0;
    }
    wcag_contrast_ratio(at_lo, gray(lo)).min(wcag_contrast_ratio(at_hi, gray(hi)))
}

impl GlassSurface {
    /// 桌布的明暗範圍經過模糊與卡片底色之後。
    fn behind(self, range: BackdropRange) -> (f32, f32) {
        let soft = range.softened(self.blur);
        // 統計取自縮小的桌布，細線與亮點會被平均掉：越雜亂的地方留越多餘裕，單純的地方不留
        let margin = (soft.hi - soft.lo) * DETAIL_MARGIN * (1.0 - self.blur);
        let soft = BackdropRange {
            lo: (soft.lo - margin).max(0.0),
            hi: (soft.hi + margin).min(1.0),
            ..soft
        };
        let tint = |v: f32| v + (self.tint.0 - v) * self.tint.1;
        (tint(soft.lo), tint(soft.hi))
    }

    /// 襯底的顏色（與字色相反）。
    pub(crate) const fn scrim_color(self, alpha: f32) -> ColorRgba {
        let v = 1.0 - self.ink;
        ColorRgba::new(v, v, v, alpha)
    }

    /// 在 `range` 上要讓 `color` 達到 `min` 對比，需要多深的襯底。
    fn needed(self, color: ColorRgba, range: BackdropRange, min: f32) -> f32 {
        let (lo, hi) = self.behind(range);
        let base = 1.0 - self.ink;
        for step in 0..=45_u8 {
            let a = f32::from(step) * 0.02;
            let under = |v: f32| v + (base - v) * a;
            if worst_contrast(color, (under(lo), under(hi))) >= min {
                return a;
            }
        }
        MAX_SCRIM
    }

    /// 文字需要的襯底深度。
    pub(crate) fn text_scrim(self, color: ColorRgba, range: BackdropRange) -> f32 {
        self.needed(color, range, MIN_TEXT)
    }

    /// 圖形（進度條、圓環、折線）需要的光暈深度。
    pub(crate) fn graphic_scrim(self, color: ColorRgba, range: BackdropRange) -> f32 {
        self.needed(color, range, MIN_GRAPHIC)
    }

    /// 襯底已經是 `scrim` 時文字的顏色：保留色相，只在仍不足時往字色靠一點。
    pub(crate) fn text_color(
        self,
        color: ColorRgba,
        range: BackdropRange,
        scrim: f32,
    ) -> ColorRgba {
        let (lo, hi) = self.behind(range);
        let under = |v: f32| v + (1.0 - self.ink - v) * scrim;
        let back = (under(lo), under(hi));
        (0..=20_u8)
            .map(|step| ColorRgba {
                a: color.a,
                ..mix_rgb(color, gray(self.ink), f32::from(step) * 0.05)
            })
            .find(|c| worst_contrast(*c, back) >= MIN_TEXT)
            .unwrap_or(ColorRgba {
                a: color.a,
                ..gray(self.ink)
            })
    }
}

/// 替通透的卡片選字色並畫出玻璃的邊。`range` 為整張卡片後方的明暗範圍（`None` 為沒有桌布圖片）。
///
/// 主題預設與更不透明的卡片原樣傳回；高對比也不使用玻璃。
pub(crate) fn apply(
    toned: &ThemePalette,
    mode: ThemeMode,
    tone: WidgetToneConfig,
    range: Option<BackdropRange>,
) -> (ThemePalette, Option<GlassSurface>) {
    let clear = tone.clear_factor();
    let thin = 1.0 - tone.frost_factor();
    if toned.high_contrast || thin <= 0.001 || (range.is_none() && clear <= 0.001) {
        return (*toned, None);
    }
    let range = range.unwrap_or(BackdropRange::UNKNOWN);
    let tint_alpha = toned.surface_bg.a * (1.0 - clear);
    let surface = |ink: f32| GlassSurface {
        blur: 1.0 - clear,
        tint: (gray_of(toned.surface_bg), tint_alpha),
        ink,
    };
    // 兩種字色各自需要多少襯底：最不利處加上平均處，選較省的；差不多時（越接近主題預設越寬）維持主題原本的字色
    let cost = |ink: f32| {
        let glass = surface(ink);
        let color = ColorRgba {
            a: INK_ALPHA[1],
            ..gray(ink)
        };
        let flat = BackdropRange {
            lo: range.mean,
            hi: range.mean,
            soft: (range.mean, range.mean),
            ..range
        };
        glass.text_scrim(color, range) + glass.text_scrim(color, flat)
    };
    let (white, black) = (cost(1.0), cost(0.0));
    let own_dark = toned.has_dark_ink();
    let dark_ink = if (white - black).abs() < 0.06 + 0.3 * (1.0 - thin) {
        own_dark
    } else {
        black < white
    };
    let ink = if dark_ink { 0.0 } else { 1.0 };
    let mut out = *toned;
    if dark_ink != own_dark {
        out = ThemePalette {
            surface_bg: toned.surface_bg,
            surface_bg_fallback: toned.surface_bg_fallback,
            surface_border: toned.surface_border,
            surface_edge_shadow: toned.surface_edge_shadow,
            shadow_alpha: toned.shadow_alpha,
            ..ThemePalette::for_mode(if dark_ink {
                ThemeMode::Light
            } else {
                ThemeMode::Dark
            })
        };
        // 使用者選的顏色與桌布取色不跟著換
        if tone.effective_strength() > 0.001
            || tone.accent_hue_deg.is_some()
            || matches!(mode, ThemeMode::Tinted)
        {
            out.accent = toned.accent;
        }
    }
    out.surface_bg.a = tint_alpha;
    out.surface_bg_fallback.a *= 1.0 - clear;
    out.text_shadow_alpha = 0.0;
    // 靠近主題預設時逐漸回到原本的次要文字濃度，滑桿拉過去才不會突然變色
    let blend = (thin * 4.0).min(1.0);
    let toward = |from: f32, to: f32| from + (to - from) * blend;
    for (slot, alpha) in [
        &mut out.text_primary,
        &mut out.text_secondary,
        &mut out.text_tertiary,
    ]
    .into_iter()
    .zip(INK_ALPHA)
    {
        *slot = ColorRgba {
            a: toward(slot.a, alpha).max(slot.a),
            ..mix_rgb(*slot, gray(ink), blend)
        };
    }
    let track = toward(out.gauge_track.a, 0.26).max(out.gauge_track.a);
    out.gauge_track.a = track;
    // 玻璃的邊：內白外黑兩條均勻的細線，亮、暗桌布上都看得見；依使用者選的邊框強度，「無」就不畫
    let rim = tone.border.alpha_factor();
    let edge = |from: f32, to: f32| from + (to * rim - from) * clear;
    if clear > 0.001 {
        out.surface_border = ColorRgba {
            a: edge(out.surface_border.a, 0.34),
            ..mix_rgb(out.surface_border, gray(1.0), clear)
        };
        out.surface_edge_shadow = ColorRgba {
            a: edge(out.surface_edge_shadow.a, 0.22),
            ..mix_rgb(out.surface_edge_shadow, gray(0.0), clear)
        };
    }
    (out, Some(surface(ink)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(lo: f32, hi: f32) -> BackdropRange {
        BackdropRange {
            lo,
            mean: f32::midpoint(lo, hi),
            hi,
            soft: (lo, hi),
        }
    }

    fn at(mode: ThemeMode, glass_pct: u8, behind: BackdropRange) -> (ThemePalette, GlassSurface) {
        let tone = WidgetToneConfig {
            glass_pct,
            ..WidgetToneConfig::default()
        };
        let toned = ThemePalette::for_mode(mode).apply_widget_tone_with_backdrop(
            mode,
            tone,
            Some(behind.mean),
        );
        let (palette, glass) = apply(&toned, mode, tone, Some(behind));
        (palette, glass.expect("glass"))
    }

    /// 深色、亮色、雜亂與中灰的桌布。
    fn walls() -> [BackdropRange; 5] {
        [
            range(0.0, 0.15),
            range(0.85, 1.0),
            range(0.0, 1.0),
            range(0.3, 0.7),
            range(0.5, 0.5),
        ]
    }

    #[test]
    fn text_reaches_its_contrast_at_every_step_over_every_wallpaper() {
        for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Tinted] {
            for glass_pct in [0, 5, 10, 15, 20, 30, 45, 60, 65] {
                for wall in walls() {
                    let (palette, glass) = at(mode, glass_pct, wall);
                    for ink in [
                        palette.text_primary,
                        palette.text_secondary,
                        palette.text_tertiary,
                    ] {
                        let scrim = glass.text_scrim(ink, wall);
                        let (lo, hi) = glass.behind(wall);
                        let under = |v: f32| v + (1.0 - glass.ink - v) * scrim;
                        let got = worst_contrast(ink, (under(lo), under(hi)));
                        assert!(got >= 4.5, "{mode:?} {glass_pct} {wall:?} {got}");
                    }
                }
            }
        }
    }

    #[test]
    fn coloured_text_keeps_its_hue_and_its_contrast() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            for wall in walls() {
                let (palette, glass) = at(mode, 0, wall);
                for color in [palette.danger, palette.success, palette.water] {
                    let scrim = glass.text_scrim(color, wall);
                    let shown = glass.text_color(color, wall, scrim);
                    let saturation = |c: ColorRgba| {
                        let hi = c.r.max(c.g).max(c.b);
                        (hi - c.r.min(c.g).min(c.b)) / hi.max(0.001)
                    };
                    assert!(
                        saturation(shown) > saturation(color) * 0.6,
                        "{mode:?} {wall:?} {shown:?}"
                    );
                    let (lo, hi) = glass.behind(wall);
                    let under = |v: f32| v + (1.0 - glass.ink - v) * scrim;
                    assert!(worst_contrast(shown, (under(lo), under(hi))) >= 4.5);
                }
            }
        }
    }

    #[test]
    fn calm_wallpapers_need_no_scrim() {
        let (palette, glass) = at(ThemeMode::Light, 0, range(0.0, 0.12));
        assert!((glass.ink - 1.0).abs() < f32::EPSILON, "暗桌布用白字");
        assert!(glass.text_scrim(palette.text_primary, range(0.0, 0.12)) < 0.01);
        let (palette, glass) = at(ThemeMode::Dark, 0, range(0.88, 1.0));
        assert!(glass.ink < 0.5, "亮桌布用黑字");
        assert!(glass.text_scrim(palette.text_primary, range(0.88, 1.0)) < 0.01);
    }

    #[test]
    fn default_opaque_and_high_contrast_cards_are_left_alone() {
        let wall = Some(range(0.0, 1.0));
        for glass_pct in [80, 90, 100] {
            let tone = WidgetToneConfig {
                glass_pct,
                ..WidgetToneConfig::default()
            };
            let base = ThemePalette::for_mode(ThemeMode::Dark);
            assert!(apply(&base, ThemeMode::Dark, tone, wall).1.is_none());
        }
        let hc = ThemePalette::for_mode(ThemeMode::HighContrast);
        let clear = WidgetToneConfig {
            glass_pct: 0,
            ..WidgetToneConfig::default()
        };
        assert!(apply(&hc, ThemeMode::HighContrast, clear, wall).1.is_none());
    }
}
