//! 天氣圖示（實心填色風格，於 14–28 DIP 小尺寸仍可一眼辨識）。
//!
//! 雲以呼叫端指定的顏色填滿；太陽固定為暖黃、雨滴為天藍、閃電為琥珀，
//! 與系統天氣小工具的多色符號一致。

#![allow(unsafe_code)]

use deskkit_common::ColorRgba;
use windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush;

use crate::RenderError;
use crate::device::classify_dx_error;
use crate::icons_actions::IconPen;

const SUN: ColorRgba = ColorRgba::new(1.0, 0.78, 0.16, 1.0);
const RAIN: ColorRgba = ColorRgba::new(0.25, 0.63, 1.0, 1.0);
const BOLT: ColorRgba = ColorRgba::new(1.0, 0.72, 0.10, 1.0);

/// 本模組支援的天氣圖示名稱。
#[must_use]
pub fn is_weather_icon(name: &str) -> bool {
    matches!(
        name,
        "sun" | "cloud" | "cloud_sun" | "rain" | "storm" | "snow"
    )
}

/// 繪製天氣圖示；名稱不屬於本模組時回傳 `Ok(false)`。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
pub(crate) unsafe fn draw_weather_icon(
    pen: &IconPen<'_>,
    name: &str,
    alpha: f32,
) -> Result<bool, RenderError> {
    let tint = |c: ColorRgba| ColorRgba::new(c.r, c.g, c.b, c.a * alpha);
    // SAFETY: 呼叫端確保位於有效繪製階段；筆刷建立後僅於本函式內使用。
    unsafe {
        let brush = |c: ColorRgba| -> Result<ID2D1SolidColorBrush, RenderError> {
            pen.ctx
                .CreateSolidColorBrush(
                    &windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
                        r: c.r,
                        g: c.g,
                        b: c.b,
                        a: c.a,
                    },
                    None,
                )
                .map_err(|e| classify_dx_error("weather brush", &e))
        };
        match name {
            "sun" => {
                let sun = brush(tint(SUN))?;
                draw_sun(&pen.with_brush(&sun), 0.0, 0.0, 0.40, 0.92);
            }
            "cloud" => draw_cloud(pen, 0.0, 0.10, 1.0),
            "cloud_sun" => {
                let sun = brush(tint(SUN))?;
                draw_sun(&pen.with_brush(&sun), 0.36, -0.34, 0.27, 0.66);
                draw_cloud(pen, -0.08, 0.26, 0.86);
            }
            "rain" => {
                draw_cloud(pen, 0.0, -0.18, 0.92);
                let rain = brush(tint(RAIN))?;
                let drops = pen.with_brush(&rain);
                for x in [-0.42, 0.0, 0.42] {
                    drops.line(x + 0.10, 0.50, x - 0.08, 0.90);
                }
            }
            "storm" => {
                draw_cloud(pen, 0.0, -0.20, 0.92);
                let bolt = brush(tint(BOLT))?;
                let b = pen.with_brush(&bolt);
                b.triangle([(0.16, 0.30), (-0.26, 0.72), (0.06, 0.66)])?;
                b.triangle([(-0.04, 0.60), (0.26, 0.56), (-0.14, 1.0)])?;
            }
            "snow" => {
                draw_cloud(pen, 0.0, -0.18, 0.92);
                let flake = brush(tint(RAIN))?;
                let f = pen.with_brush(&flake);
                for x in [-0.44, 0.0, 0.44] {
                    f.dot(x, 0.72, 0.12);
                }
            }
            _ => return Ok(false),
        }
    }
    Ok(true)
}

/// 實心太陽：圓盤加八道圓頭光芒。
unsafe fn draw_sun(pen: &IconPen<'_>, ox: f32, oy: f32, disc: f32, reach: f32) {
    // SAFETY: 呼叫端位於有效繪製階段。
    unsafe {
        pen.dot(ox, oy, disc);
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

/// 實心雲朵：圓角底座加兩團隆起。
unsafe fn draw_cloud(pen: &IconPen<'_>, ox: f32, oy: f32, scale: f32) {
    // SAFETY: 呼叫端位於有效繪製階段。
    unsafe {
        pen.round_rect(
            ox - 0.92 * scale,
            oy - 0.06 * scale,
            ox + 0.92 * scale,
            oy + 0.50 * scale,
            0.28 * scale,
            true,
        );
        pen.dot(ox - 0.26 * scale, oy - 0.10 * scale, 0.42 * scale);
        pen.dot(ox + 0.34 * scale, oy + 0.02 * scale, 0.30 * scale);
    }
}
