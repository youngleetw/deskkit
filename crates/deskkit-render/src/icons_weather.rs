//! Quiet Glass / Apple Weather 風格多層半透明漸層向量天氣圖示（單一封閉平滑雲朵路徑，零重疊接縫、14–28 DIP 依然清晰銳利）。
//!
//! - **暖黃柔光太陽**：深色表面校準為 `#FFD60A` 搭配柔和徑向光暈與暖金漸層圓盤；
//! - **分層毛玻璃雲朵**：頂亮底微陰影之垂直線性漸層（`ID2D1LinearGradientBrush`）＋微妙底部雲影層次；
//! - **天藍雨滴**：深色表面校準為 `#64D2FF` 之圓潤水滴造型（取代生硬直線）；
//! - **高對比模式**：嚴格停用所有硬編碼彩度、漸層與光暈，100% 以呼叫端系統色單色繪製；
//! - **淺色卡片**：採沉穩銀灰漸層雲層與高對比晴藍雨滴，杜絕白底白雲不可見問題。

#![allow(unsafe_code)]

use deskkit_common::ColorRgba;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
    D2D1_GRADIENT_STOP,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, ID2D1LinearGradientBrush, ID2D1PathGeometry1,
    ID2D1RadialGradientBrush, ID2D1RenderTarget, ID2D1SolidColorBrush,
};
use windows_numerics::Vector2;

use crate::RenderError;
use crate::device::classify_dx_error;
use crate::icons::IconSurface;
use crate::icons_actions::IconPen;

/// Quiet Glass 深色表面暖黃柔光太陽色（`#FFD60A`）。
const SUN_DARK: ColorRgba = ColorRgba::new(1.0, 214.0 / 255.0, 10.0 / 255.0, 1.0);
const SUN_LIGHT: ColorRgba = ColorRgba::new(0.95, 0.64, 0.02, 1.0);
/// Quiet Glass 深色表面天藍雨滴色（`#64D2FF`）。
const RAIN_DARK: ColorRgba = ColorRgba::new(100.0 / 255.0, 210.0 / 255.0, 1.0, 1.0);
const RAIN_LIGHT: ColorRgba = ColorRgba::new(0.05, 0.50, 0.92, 1.0);
const BOLT_DARK: ColorRgba = ColorRgba::new(1.0, 0.78, 0.14, 1.0);
const BOLT_LIGHT: ColorRgba = ColorRgba::new(0.92, 0.56, 0.04, 1.0);
const SNOW_DARK: ColorRgba = ColorRgba::new(0.74, 0.90, 1.0, 1.0);
const SNOW_LIGHT: ColorRgba = ColorRgba::new(0.24, 0.56, 0.90, 1.0);

/// 本模組支援的天氣圖示名稱。
#[must_use]
pub fn is_weather_icon(name: &str) -> bool {
    matches!(
        name,
        "sun" | "cloud" | "cloud_sun" | "rain" | "storm" | "snow"
    )
}

/// 依繪製表面語境決定雲朵基礎代表色（完全脫離色相猜測，杜絕淺色白底白雲、自訂紫紅雲與高對比變淡）。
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

/// 依繪製表面語境決定雲朵垂直漸層之 `(頂部高光色, 底部微陰影色)`。
///
/// - 高對比模式下雙端均強制回傳 `caller`，維持 100% 單色安全降級；
/// - 深色背景呈現頂亮半透珠白至底微冷灰的毛玻璃層次；
/// - 淺色背景呈現沉穩亮銀灰至深石板灰，確保淺底清晰立體。
#[must_use]
pub fn resolve_cloud_gradient(
    caller: ColorRgba,
    surface: IconSurface,
    overcast: bool,
) -> (ColorRgba, ColorRgba) {
    if surface.high_contrast {
        return (caller, caller);
    }
    let a = caller.a.clamp(0.0, 1.0);
    if surface.light_surface {
        if overcast {
            (
                ColorRgba::new(0.50, 0.56, 0.65, a * 0.92),
                ColorRgba::new(0.34, 0.40, 0.49, a * 0.96),
            )
        } else {
            (
                ColorRgba::new(0.58, 0.64, 0.73, a * 0.94),
                ColorRgba::new(0.40, 0.46, 0.56, a * 0.96),
            )
        }
    } else if overcast {
        (
            ColorRgba::new(0.93, 0.96, 1.0, a * 0.90),
            ColorRgba::new(0.66, 0.73, 0.85, a * 0.76),
        )
    } else {
        (
            ColorRgba::new(1.0, 1.0, 1.0, a * 0.95),
            ColorRgba::new(0.76, 0.83, 0.94, a * 0.80),
        )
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
                .CreateSolidColorBrush(&to_d2d_color(c), None)
                .map_err(|e| classify_dx_error("weather brush", &e))
        };
        let overcast = name == "cloud";
        let cloud_brush = brush(resolve_cloud_color(caller_color, surface, overcast))?;
        let cloud_pen = pen.with_brush(&cloud_brush);

        match name {
            "sun" => {
                let sun_color = accent(SUN_DARK, SUN_LIGHT);
                let sun = brush(sun_color)?;
                draw_sun(
                    &pen.with_brush(&sun),
                    sun_color,
                    surface,
                    0.0,
                    0.0,
                    0.42,
                    0.88,
                );
            }
            // 光學補償：雲的實際輪廓只佔方框約七成寬、四成高，放大並置中，與太陽等圖示看起來等大
            "cloud" => draw_cloud(&cloud_pen, caller_color, surface, overcast, 0.0, 0.05, 1.12)?,
            "cloud_sun" => {
                let sun_color = accent(SUN_DARK, SUN_LIGHT);
                let sun = brush(sun_color)?;
                draw_cloud_sun(
                    &pen.with_brush(&sun),
                    &cloud_pen,
                    sun_color,
                    caller_color,
                    surface,
                )?;
            }
            "rain" => {
                draw_cloud(&cloud_pen, caller_color, surface, false, 0.0, -0.20, 0.90)?;
                let rain_color = accent(RAIN_DARK, RAIN_LIGHT);
                let rain = brush(rain_color)?;
                let drops = pen.with_brush(&rain);
                for (x, y) in [(-0.42_f32, 0.60_f32), (0.0, 0.70), (0.42, 0.60)] {
                    draw_raindrop(&drops, rain_color, surface, x, y)?;
                }
            }
            "storm" => {
                draw_cloud(&cloud_pen, caller_color, surface, false, 0.0, -0.22, 0.90)?;
                let bolt_color = accent(BOLT_DARK, BOLT_LIGHT);
                let bolt = brush(bolt_color)?;
                let b = pen.with_brush(&bolt);
                // 單一 6 點封閉閃電多邊形，消除兩三角形交接處的半透明疊色接縫
                b.polygon(&[
                    (0.14, 0.24),
                    (-0.24, 0.64),
                    (0.02, 0.62),
                    (-0.14, 0.96),
                    (0.24, 0.52),
                    (-0.02, 0.54),
                ])?;
            }
            "snow" => {
                draw_cloud(&cloud_pen, caller_color, surface, false, 0.0, -0.18, 0.90)?;
                let snow_color = accent(SNOW_DARK, SNOW_LIGHT);
                let flake = brush(snow_color)?;
                let f = pen.with_brush(&flake);
                for (x, y) in [(-0.42_f32, 0.68_f32), (0.0, 0.78), (0.42, 0.68)] {
                    if !surface.high_contrast {
                        draw_soft_halo(
                            pen,
                            x,
                            y,
                            0.24,
                            snow_color,
                            if surface.light_surface { 0.22 } else { 0.34 },
                        );
                    }
                    f.dot(x, y, 0.12);
                }
            }
            _ => return Ok(false),
        }
    }
    Ok(true)
}

/// 多雲時晴複合繪製：依高對比與小尺寸語境調整太陽位置與光芒數，確保與雲層分明。
unsafe fn draw_cloud_sun(
    sun_pen: &IconPen<'_>,
    cloud_pen: &IconPen<'_>,
    sun_color: ColorRgba,
    caller_color: ColorRgba,
    surface: IconSurface,
) -> Result<(), RenderError> {
    let small_icon = sun_pen.r * 2.0 <= 18.5;
    // SAFETY: 呼叫端位於有效繪製階段。
    unsafe {
        if surface.high_contrast {
            draw_hollow_sun(sun_pen, 0.40, -0.40, 0.25, 0.60);
            draw_cloud(cloud_pen, caller_color, surface, false, -0.14, 0.28, 0.82)
        } else if small_icon {
            draw_compact_sun(sun_pen, sun_color, surface, 0.36, -0.34, 0.32, 0.68);
            draw_cloud(cloud_pen, caller_color, surface, false, -0.12, 0.24, 0.86)
        } else {
            draw_sun(sun_pen, sun_color, surface, 0.34, -0.34, 0.28, 0.66);
            draw_cloud(cloud_pen, caller_color, surface, false, -0.10, 0.24, 0.84)
        }
    }
}

/// 暖黃柔光太陽：柔和徑向光暈＋漸層圓盤＋八道圓頭短光芒（高對比模式下自動退回純單色）。
unsafe fn draw_sun(
    pen: &IconPen<'_>,
    sun_color: ColorRgba,
    surface: IconSurface,
    ox: f32,
    oy: f32,
    disc: f32,
    reach: f32,
) {
    // SAFETY: 呼叫端位於有效繪製階段。
    unsafe {
        draw_sun_disc(pen, sun_color, surface, ox, oy, disc);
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

/// 小尺寸多雲時晴用柔光太陽（`FP-174`）：飽滿柔光圓盤加右上外緣 4 道短光芒，在 14–18 DIP 下依然清晰銳利。
unsafe fn draw_compact_sun(
    pen: &IconPen<'_>,
    sun_color: ColorRgba,
    surface: IconSurface,
    ox: f32,
    oy: f32,
    disc: f32,
    reach: f32,
) {
    // SAFETY: 呼叫端位於有效繪製階段。
    unsafe {
        draw_sun_disc(pen, sun_color, surface, ox, oy, disc);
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

/// 繪製太陽核心圓盤（非高對比模式附帶柔和外光暈與頂亮暖金徑向漸層）。
unsafe fn draw_sun_disc(
    pen: &IconPen<'_>,
    sun_color: ColorRgba,
    surface: IconSurface,
    ox: f32,
    oy: f32,
    disc: f32,
) {
    // SAFETY: 呼叫端位於有效繪製階段。
    unsafe {
        if surface.high_contrast {
            pen.dot(ox, oy, disc);
            return;
        }
        let halo_peak = if surface.light_surface { 0.26 } else { 0.42 };
        draw_soft_halo(pen, ox, oy, disc * 2.05, sun_color, halo_peak);

        let center = Vector2 {
            X: pen.cx + pen.r * ox,
            Y: pen.cy + pen.r * oy,
        };
        let radius = pen.r * disc;
        let el = D2D1_ELLIPSE {
            point: center,
            radiusX: radius,
            radiusY: radius,
        };
        let highlight = if surface.light_surface {
            mix_color(
                sun_color,
                ColorRgba::new(1.0, 0.90, 0.40, sun_color.a),
                0.42,
            )
        } else {
            mix_color(
                sun_color,
                ColorRgba::new(1.0, 0.97, 0.72, sun_color.a),
                0.48,
            )
        };
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: to_d2d_color(highlight),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: to_d2d_color(sun_color),
            },
        ];
        let offset = Vector2 {
            X: -radius * 0.24,
            Y: -radius * 0.24,
        };
        if let Some(grad) = radial_gradient_brush(pen.ctx, &stops, center, offset, radius) {
            pen.ctx.FillEllipse(&raw const el, &grad);
        } else {
            pen.ctx.FillEllipse(&raw const el, pen.brush);
        }
    }
}

/// 以徑向漸層繪製柔和發散光暈。
unsafe fn draw_soft_halo(
    pen: &IconPen<'_>,
    ox: f32,
    oy: f32,
    radius_ratio: f32,
    color: ColorRgba,
    peak_alpha: f32,
) {
    let center = Vector2 {
        X: pen.cx + pen.r * ox,
        Y: pen.cy + pen.r * oy,
    };
    let radius = pen.r * radius_ratio;
    let a = color.a.clamp(0.0, 1.0) * peak_alpha;
    if a <= 0.004 || radius <= 0.5 {
        return;
    }
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: D2D1_COLOR_F {
                r: color.r,
                g: color.g,
                b: color.b,
                a,
            },
        },
        D2D1_GRADIENT_STOP {
            position: 0.55,
            color: D2D1_COLOR_F {
                r: color.r,
                g: color.g,
                b: color.b,
                a: a * 0.36,
            },
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: D2D1_COLOR_F {
                r: color.r,
                g: color.g,
                b: color.b,
                a: 0.0,
            },
        },
    ];
    let el = D2D1_ELLIPSE {
        point: center,
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: 呼叫端位於有效繪製階段；徑向筆刷建立成功即繪製並釋放。
    unsafe {
        if let Some(grad) =
            radial_gradient_brush(pen.ctx, &stops, center, Vector2::default(), radius)
        {
            pen.ctx.FillEllipse(&raw const el, &grad);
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
            .DrawEllipse(&raw const ring, pen.brush, pen.sw, pen.stroke);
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

/// 建立單一封閉平滑雲朵路徑（連續三次貝茲曲線，零重疊圓接縫）。
unsafe fn build_cloud_path(
    pen: &IconPen<'_>,
    ox: f32,
    oy: f32,
    scale: f32,
) -> Result<ID2D1PathGeometry1, RenderError> {
    let pt = |x: f32, y: f32| Vector2 {
        X: pen.cx + pen.r * (ox + x * scale),
        Y: pen.cy + pen.r * (oy + y * scale),
    };
    // SAFETY: 路徑幾何於本區塊建立並關閉後回傳給呼叫端。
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
        Ok(path)
    }
}

/// 分層毛玻璃雲朵：頂亮底微陰影之垂直線性漸層＋微妙底部雲影層次（高對比模式降級為純單色實心雲）。
#[allow(clippy::too_many_arguments)]
unsafe fn draw_cloud(
    pen: &IconPen<'_>,
    caller_color: ColorRgba,
    surface: IconSurface,
    overcast: bool,
    ox: f32,
    oy: f32,
    scale: f32,
) -> Result<(), RenderError> {
    // SAFETY: 路徑與漸層筆刷皆於有效 Direct2D 繪製階段建立並立即使用。
    unsafe {
        if surface.high_contrast {
            let path = build_cloud_path(pen, ox, oy, scale)?;
            pen.ctx.FillGeometry(&path, pen.brush, None);
            return Ok(());
        }

        // Layer 1：底部微陰影層（略往下偏 0.06 * scale），為雲朵建立自然柔和的毛玻璃厚度
        let a = caller_color.a.clamp(0.0, 1.0);
        let shadow_col = if surface.light_surface {
            ColorRgba::new(0.22, 0.27, 0.36, a * 0.16)
        } else {
            ColorRgba::new(0.42, 0.52, 0.68, a * 0.22)
        };
        if let Ok(shadow_brush) = pen
            .ctx
            .CreateSolidColorBrush(&to_d2d_color(shadow_col), None)
        {
            let shadow_path = build_cloud_path(pen, ox, oy + 0.06 * scale, scale * 0.97)?;
            pen.ctx.FillGeometry(&shadow_path, &shadow_brush, None);
        }

        // Layer 2：主雲朵本體（頂亮底微陰影三段垂直線性漸層）
        let path = build_cloud_path(pen, ox, oy, scale)?;
        let (top_col, bot_col) = resolve_cloud_gradient(caller_color, surface, overcast);
        let mid_col = mix_color(top_col, bot_col, 0.35);
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: to_d2d_color(top_col),
            },
            D2D1_GRADIENT_STOP {
                position: 0.52,
                color: to_d2d_color(mid_col),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: to_d2d_color(bot_col),
            },
        ];
        let x_mid = pen.cx + pen.r * ox;
        let y_top = pen.cy + pen.r * (oy - 0.56 * scale);
        let y_bot = pen.cy + pen.r * (oy + 0.46 * scale);
        if let Some(grad) = linear_gradient_brush(pen.ctx, &stops, (x_mid, y_top), (x_mid, y_bot)) {
            pen.ctx.FillGeometry(&path, &grad, None);
        } else {
            pen.ctx.FillGeometry(&path, pen.brush, None);
        }
    }
    Ok(())
}

/// 圓潤斜落水滴造型（三次貝茲水滴路徑＋垂直柔光漸層；高對比模式維持單色實心）。
unsafe fn draw_raindrop(
    pen: &IconPen<'_>,
    rain_color: ColorRgba,
    surface: IconSurface,
    ox: f32,
    oy: f32,
) -> Result<(), RenderError> {
    let pt = |x: f32, y: f32| Vector2 {
        X: pen.cx + pen.r * (ox + x),
        Y: pen.cy + pen.r * (oy + y),
    };
    // SAFETY: 水滴路徑與漸層筆刷於本區塊建立、關閉並立即填色。
    unsafe {
        let path = pen
            .gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("raindrop path", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("raindrop open", &e))?;
        // 略微向左下傾斜的水滴，頂尖微圓、底部飽滿圓潤
        let tip = pt(0.05, -0.17);
        sink.BeginFigure(tip, D2D1_FIGURE_BEGIN_FILLED);
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: pt(0.13, 0.02),
            point2: pt(0.10, 0.19),
            point3: pt(-0.03, 0.19),
        });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: pt(-0.16, 0.19),
            point2: pt(-0.13, 0.01),
            point3: tip,
        });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()
            .map_err(|e| classify_dx_error("raindrop close", &e))?;

        if surface.high_contrast {
            pen.ctx.FillGeometry(&path, pen.brush, None);
            return Ok(());
        }

        let top_col = mix_color(
            rain_color,
            ColorRgba::new(1.0, 1.0, 1.0, rain_color.a),
            if surface.light_surface { 0.18 } else { 0.30 },
        );
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: to_d2d_color(top_col),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: to_d2d_color(rain_color),
            },
        ];
        let start = (pen.cx + pen.r * (ox + 0.05), pen.cy + pen.r * (oy - 0.17));
        let end = (pen.cx + pen.r * (ox - 0.03), pen.cy + pen.r * (oy + 0.19));
        if let Some(grad) = linear_gradient_brush(pen.ctx, &stops, start, end) {
            pen.ctx.FillGeometry(&path, &grad, None);
        } else {
            pen.ctx.FillGeometry(&path, pen.brush, None);
        }
    }
    Ok(())
}

/// 建立線性漸層筆刷（建立失敗時回傳 `None`，由呼叫端優雅退回純色）。
unsafe fn linear_gradient_brush(
    ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
    stops: &[D2D1_GRADIENT_STOP],
    start: (f32, f32),
    end: (f32, f32),
) -> Option<ID2D1LinearGradientBrush> {
    // SAFETY: `ctx` 為有效 Direct2D 裝置內容。
    unsafe {
        let collection = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        )
        .ok()?;
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: Vector2 {
                X: start.0,
                Y: start.1,
            },
            endPoint: Vector2 { X: end.0, Y: end.1 },
        };
        ctx.CreateLinearGradientBrush(&raw const props, None, &collection)
            .ok()
    }
}

/// 建立徑向漸層筆刷（建立失敗時回傳 `None`，由呼叫端優雅退回純色）。
unsafe fn radial_gradient_brush(
    ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
    stops: &[D2D1_GRADIENT_STOP],
    center: Vector2,
    origin_offset: Vector2,
    radius: f32,
) -> Option<ID2D1RadialGradientBrush> {
    // SAFETY: `ctx` 為有效 Direct2D 裝置內容。
    unsafe {
        let collection = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        )
        .ok()?;
        let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
            center,
            gradientOriginOffset: origin_offset,
            radiusX: radius,
            radiusY: radius,
        };
        ctx.CreateRadialGradientBrush(&raw const props, None, &collection)
            .ok()
    }
}

fn mix_color(a: ColorRgba, b: ColorRgba, t: f32) -> ColorRgba {
    let k = t.clamp(0.0, 1.0);
    ColorRgba::new(
        a.r + (b.r - a.r) * k,
        a.g + (b.g - a.g) * k,
        a.b + (b.b - a.b) * k,
        a.a + (b.a - a.a) * k,
    )
}

const fn to_d2d_color(c: ColorRgba) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_matches_quiet_glass_calibration() {
        // #FFD60A
        assert!((SUN_DARK.r - 1.0).abs() < 1e-4);
        assert!((SUN_DARK.g - 214.0 / 255.0).abs() < 1e-4);
        assert!((SUN_DARK.b - 10.0 / 255.0).abs() < 1e-4);
        // #64D2FF
        assert!((RAIN_DARK.r - 100.0 / 255.0).abs() < 1e-4);
        assert!((RAIN_DARK.g - 210.0 / 255.0).abs() < 1e-4);
        assert!((RAIN_DARK.b - 1.0).abs() < 1e-4);
    }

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
        assert_eq!(resolve_cloud_gradient(black, hc, false), (black, black));
        assert_eq!(resolve_cloud_gradient(white, hc, true), (white, white));
        assert_eq!(
            resolve_weather_accent(black, hc, SUN_DARK, SUN_LIGHT),
            black
        );
    }

    #[test]
    fn light_and_dark_clouds_stay_neutral_and_top_brighter_than_bottom() {
        let purple = ColorRgba::new(0.75, 0.35, 0.95, 1.0);
        let light_surface = IconSurface {
            high_contrast: false,
            light_surface: true,
        };
        let dark_surface = IconSurface {
            high_contrast: false,
            light_surface: false,
        };

        let light_cloud = resolve_cloud_color(purple, light_surface, false);
        assert!(light_cloud.r < 0.65 && light_cloud.g < 0.65 && light_cloud.b < 0.70);
        assert!((light_cloud.r - light_cloud.b).abs() < 0.16);

        let dark_cloud = resolve_cloud_color(purple, dark_surface, false);
        assert!(dark_cloud.r > 0.90 && dark_cloud.g > 0.92 && dark_cloud.b > 0.95);

        let (lt, lb) = resolve_cloud_gradient(purple, light_surface, false);
        assert!(lt.r > lb.r && lt.g > lb.g && lt.b > lb.b);
        assert!(lt.r < 0.70, "淺底雲頂應保持清楚銀灰而非純白");

        let (dt, db) = resolve_cloud_gradient(purple, dark_surface, false);
        assert!(dt.r > db.r && dt.g > db.g && dt.b > db.b);
        assert!(dt.a > db.a, "深底雲層應由頂亮至底柔和半透");
    }
}
