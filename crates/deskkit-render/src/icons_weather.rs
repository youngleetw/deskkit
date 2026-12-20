//! Apple Weather 風格多色向量天氣圖示（單一封閉平滑雲朵路徑，零重疊接縫、14–28 DIP 依然清晰銳利）。
//!
//! 太陽採暖金黃、雨滴採晴空藍、閃電採琥珀金；雲朵依 [`IconSurface`] 語境自動切換：
//! - **高對比模式**：停用所有硬編碼彩度，全數以呼叫端系統色單色繪製，確保 WCAG 對比度；
//! - **深色卡片／彩色徽章**：採一致的 Apple Weather 潔白雲霧色，不隨自訂主題色相變色；
//! - **淺色卡片**：採沉穩銀灰雲色與高對比晴藍雨絲，杜絕白底白雲不可見問題。

#![allow(unsafe_code)]

use deskkit_common::ColorRgba;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
};
use windows::Win32::Graphics::Direct2D::{D2D1_ELLIPSE, ID2D1SolidColorBrush};
use windows_numerics::Vector2;

use crate::RenderError;
use crate::device::classify_dx_error;
use crate::icons::IconSurface;
use crate::icons_actions::IconPen;

/// Quiet Glass §3.2 校準色票：太陽／閃電 = Accent Amber `#FFD60A`／`#FF9F0A`，雨滴 = Accent Cyan `#64D2FF`。
const SUN_DARK: ColorRgba = ColorRgba::new(1.0, 0.839, 0.039, 1.0);
const SUN_LIGHT: ColorRgba = ColorRgba::new(0.96, 0.64, 0.04, 1.0);
const RAIN_DARK: ColorRgba = ColorRgba::new(0.392, 0.824, 1.0, 1.0);
const RAIN_LIGHT: ColorRgba = ColorRgba::new(0.06, 0.48, 0.94, 1.0);
const BOLT_DARK: ColorRgba = ColorRgba::new(1.0, 0.624, 0.039, 1.0);
const BOLT_LIGHT: ColorRgba = ColorRgba::new(0.92, 0.56, 0.04, 1.0);
const SNOW_DARK: ColorRgba = ColorRgba::new(0.66, 0.86, 1.0, 1.0);
const SNOW_LIGHT: ColorRgba = ColorRgba::new(0.24, 0.56, 0.90, 1.0);

/// 本模組支援的天氣圖示名稱。
#[must_use]
pub fn is_weather_icon(name: &str) -> bool {
    matches!(
        name,
        "sun" | "cloud" | "cloud_sun" | "rain" | "storm" | "snow"
    )
}

/// 依繪製表面語境決定雲朵填色（完全脫離色相猜測，杜絕淺色白底白雲、自訂紫紅雲與高對比變淡）。
#[must_use]
pub fn resolve_cloud_color(caller: ColorRgba, surface: IconSurface, overcast: bool) -> ColorRgba {
    if surface.high_contrast {
        return caller;
    }
    let alpha = caller.a.clamp(0.0, 1.0);
    if surface.light_surface {
        if overcast {
            ColorRgba::new(0.42, 0.47, 0.55, alpha.max(0.92))
        } else {
            ColorRgba::new(0.48, 0.53, 0.61, alpha.max(0.94))
        }
    } else if overcast {
        ColorRgba::new(0.88, 0.91, 0.96, alpha.max(0.90))
    } else {
        ColorRgba::new(0.95, 0.97, 1.0, alpha.max(0.94))
    }
}

/// 依繪製表面語境決定天氣裝飾色（太陽、雨滴、閃電、雪花）；高對比一律沿用 `caller`。
#[must_use]
pub fn resolve_weather_accent(
    caller: ColorRgba,
    surface: IconSurface,
    dark_col: ColorRgba,
    light_col: ColorRgba,
) -> ColorRgba {
    if surface.high_contrast {
        return caller;
    }
    let base = if surface.light_surface {
        light_col
    } else {
        dark_col
    };
    ColorRgba::new(base.r, base.g, base.b, base.a * caller.a.clamp(0.0, 1.0))
}

/// 繪製天氣圖示；名稱不屬於本模組時回傳 `Ok(false)`。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
pub(crate) unsafe fn draw_weather_icon(
    pen: &IconPen<'_>,
    name: &str,
    caller_color: ColorRgba,
    surface: IconSurface,
) -> Result<bool, RenderError> {
    if !is_weather_icon(name) {
        return Ok(false);
    }
    let accent = |d: ColorRgba, l: ColorRgba| resolve_weather_accent(caller_color, surface, d, l);
    // SAFETY: 呼叫端確保位於有效繪製階段；筆刷建立後僅於本函式內使用。
    unsafe {
        let brush = |c: ColorRgba| -> Result<ID2D1SolidColorBrush, RenderError> {
            pen.ctx
                .CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: c.r,
                        g: c.g,
                        b: c.b,
                        a: c.a,
                    },
                    None,
                )
                .map_err(|e| classify_dx_error("weather brush", &e))
        };
        let overcast = name == "cloud";
        let cloud_brush = brush(resolve_cloud_color(caller_color, surface, overcast))?;
        let cloud_pen = pen.with_brush(&cloud_brush);

        match name {
            "sun" => {
                let sun = brush(accent(SUN_DARK, SUN_LIGHT))?;
                draw_sun(&pen.with_brush(&sun), 0.0, 0.0, 0.42, 0.90);
            }
            // 光學補償：雲的實際輪廓只佔方框約七成寬、四成高，放大並置中，與太陽等圖示看起來等大
            "cloud" => draw_cloud(&cloud_pen, 0.0, 0.05, 1.12)?,
            "cloud_sun" => {
                let sun = brush(accent(SUN_DARK, SUN_LIGHT))?;
                let small_icon = pen.r * 2.0 <= 18.5;
                if surface.high_contrast {
                    // 高對比單色模式：以空心太陽環並微調右上偏移，避免與實心雲朵融成一團
                    draw_hollow_sun(&pen.with_brush(&sun), 0.40, -0.40, 0.25, 0.60);
                    draw_cloud(&cloud_pen, -0.14, 0.28, 0.82)?;
                } else if small_icon {
                    // 16 DIP 以下小尺寸預報圖示（FP-174）：只畫朝向雲朵外緣的 4 道簡潔光芒，避免與雲擠成一團
                    draw_compact_sun(&pen.with_brush(&sun), 0.36, -0.34, 0.32, 0.68);
                    draw_cloud(&cloud_pen, -0.12, 0.24, 0.86)?;
                } else {
                    draw_sun(&pen.with_brush(&sun), 0.34, -0.34, 0.28, 0.66);
                    draw_cloud(&cloud_pen, -0.10, 0.24, 0.84)?;
                }
            }
            "rain" => {
                draw_cloud(&cloud_pen, 0.0, -0.18, 0.90)?;
                let rain = brush(accent(RAIN_DARK, RAIN_LIGHT))?;
                let drops = pen.with_brush(&rain);
                for x in [-0.40, 0.0, 0.40] {
                    drops.line(x + 0.08, 0.48, x - 0.08, 0.88);
                }
            }
            "storm" => {
                draw_cloud(&cloud_pen, 0.0, -0.22, 0.90)?;
                let bolt = brush(accent(BOLT_DARK, BOLT_LIGHT))?;
                let b = pen.with_brush(&bolt);
                b.triangle([(0.16, 0.28), (-0.24, 0.68), (0.04, 0.64)])?;
                b.triangle([(-0.04, 0.58), (0.24, 0.56), (-0.14, 0.98)])?;
            }
            "snow" => {
                draw_cloud(&cloud_pen, 0.0, -0.18, 0.90)?;
                let flake = brush(accent(SNOW_DARK, SNOW_LIGHT))?;
                let f = pen.with_brush(&flake);
                for (x, y) in [(-0.42, 0.68), (0.0, 0.78), (0.42, 0.68)] {
                    f.dot(x, y, 0.12);
                }
            }
            _ => return Ok(false),
        }
    }
    Ok(true)
}

/// 實心太陽：飽滿圓盤加八道圓頭短光芒。
unsafe fn draw_sun(pen: &IconPen<'_>, ox: f32, oy: f32, disc: f32, reach: f32) {
    // SAFETY: 呼叫端位於有效繪製階段。
    unsafe {
        pen.dot(ox, oy, disc);
        for step in 0..8_u8 {
            let (sin, cos) = (f32::from(step) * std::f32::consts::FRAC_PI_4).sin_cos();
            let inner = disc + 0.18;
            pen.line(
                ox + cos * inner,
                oy + sin * inner,
                ox + cos * reach,
                oy + sin * reach,
            );
        }
    }
}

/// 小尺寸多雲時晴用太陽（`FP-174`）：飽滿太陽圓盤加右上外緣 4 道短光芒，在 14–18 DIP 下依然清晰銳利。
unsafe fn draw_compact_sun(pen: &IconPen<'_>, ox: f32, oy: f32, disc: f32, reach: f32) {
    // SAFETY: 呼叫端位於有效繪製階段。
    unsafe {
        pen.dot(ox, oy, disc);
        // 只保留右上半外緣四道角度（-90°, -45°, 0°, 45°），避開前方雲朵不重疊糊成一團
        for angle_deg in [-90.0_f32, -45.0, 0.0, 45.0] {
            let (sin, cos) = angle_deg.to_radians().sin_cos();
            let inner = disc + 0.16;
            pen.line(
                ox + cos * inner,
                oy + sin * inner,
                ox + cos * reach,
                oy + sin * reach,
            );
        }
    }
}

/// 空心太陽環：供高對比單色多雲時晴圖示，確保太陽與前方實心雲朵層次分明。
unsafe fn draw_hollow_sun(pen: &IconPen<'_>, ox: f32, oy: f32, disc: f32, reach: f32) {
    let ring = D2D1_ELLIPSE {
        point: Vector2 {
            X: pen.cx + pen.r * ox,
            Y: pen.cy + pen.r * oy,
        },
        radiusX: pen.r * disc,
        radiusY: pen.r * disc,
    };
    // SAFETY: 呼叫端位於有效繪製階段。
    unsafe {
        pen.ctx
            .DrawEllipse(&raw const ring, pen.brush, pen.sw * 0.9, pen.stroke);
        for step in 0..8_u8 {
            let (sin, cos) = (f32::from(step) * std::f32::consts::FRAC_PI_4).sin_cos();
            let inner = disc + 0.16;
            pen.line(
                ox + cos * inner,
                oy + sin * inner,
                ox + cos * reach,
                oy + sin * reach,
            );
        }
    }
}

/// 單一封閉平滑雲朵路徑（連續三次貝茲曲線，零重疊圓接縫）。
unsafe fn draw_cloud(pen: &IconPen<'_>, ox: f32, oy: f32, scale: f32) -> Result<(), RenderError> {
    let pt = |x: f32, y: f32| Vector2 {
        X: pen.cx + pen.r * (ox + x * scale),
        Y: pen.cy + pen.r * (oy + y * scale),
    };
    // SAFETY: 路徑幾何於本區塊建立、關閉並立即填色。
    unsafe {
        let path = pen
            .gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("cloud path", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("cloud open", &e))?;
        // 由平底左圓角起筆，順時針勾勒左肩、主圓頂、右圓頂與平底
        sink.BeginFigure(pt(-0.56, 0.46), D2D1_FIGURE_BEGIN_FILLED);
        // 左端圓弧上揚
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: pt(-0.98, 0.46),
            point2: pt(-0.98, -0.10),
            point3: pt(-0.56, -0.12),
        });
        // 主雲頂（左側偏中飽滿隆起）
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: pt(-0.52, -0.68),
            point2: pt(0.24, -0.72),
            point3: pt(0.32, -0.14),
        });
        // 右側次圓頂滑落至平底右圓角
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: pt(0.94, -0.14),
            point2: pt(0.96, 0.46),
            point3: pt(0.50, 0.46),
        });
        // 平滑底部回起點
        sink.AddLine(pt(-0.56, 0.46));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()
            .map_err(|e| classify_dx_error("cloud close", &e))?;
        pen.ctx.FillGeometry(&path, pen.brush, None);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_contrast_forces_strict_caller_monochrome() {
        let black = ColorRgba::new(0.0, 0.0, 0.0, 1.0);
        let white = ColorRgba::new(1.0, 1.0, 1.0, 1.0);
        let hc = IconSurface {
            high_contrast: true,
            light_surface: true,
        };
        assert_eq!(resolve_cloud_color(black, hc, false), black);
        assert_eq!(resolve_cloud_color(white, hc, true), white);
        assert_eq!(
            resolve_weather_accent(black, hc, SUN_DARK, SUN_LIGHT),
            black
        );
    }

    #[test]
    fn light_and_dark_clouds_stay_neutral_under_custom_purple_accent() {
        let purple = ColorRgba::new(0.75, 0.35, 0.95, 1.0);
        let light_cloud = resolve_cloud_color(
            purple,
            IconSurface {
                high_contrast: false,
                light_surface: true,
            },
            false,
        );
        // 淺色卡雲朵固定為沉穩銀灰（與白底清楚對比，不變紫也不變白）
        assert!(light_cloud.r < 0.65 && light_cloud.g < 0.65 && light_cloud.b < 0.70);
        assert!((light_cloud.r - light_cloud.b).abs() < 0.16);

        let dark_cloud = resolve_cloud_color(
            purple,
            IconSurface {
                high_contrast: false,
                light_surface: false,
            },
            false,
        );
        // 深色卡雲朵固定為潔白雲霧色（不變紫）
        assert!(dark_cloud.r > 0.90 && dark_cloud.g > 0.92 && dark_cloud.b > 0.95);
    }
}
