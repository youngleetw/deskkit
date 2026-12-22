//! AI 服務圖示（Claude、`OpenAI`、Gemini、Google Antigravity、`OpenRouter`）。
//!
//! 全部是自行繪製的向量近似圖形，不含任何外部圖檔；16–20 DIP 時以輪廓與配色辨識。
//! 品牌本身是多色或有固定色的圖示使用自己的顏色；`OpenAI` 與 `OpenRouter` 的標誌是單色，
//! 沿用呼叫端的文字色。名稱加上 `-mono`（例：`claude-mono`）時以呼叫端的顏色單色繪製，用於
//! 沒有資料的狀態；高對比模式一律以呼叫端的系統色單色繪製。

#![allow(unsafe_code)]

use deskkit_common::ColorRgba;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
};
use windows::Win32::Graphics::Direct2D::{D2D1_QUADRATIC_BEZIER_SEGMENT, ID2D1PathGeometry};
use windows_numerics::Vector2;

use crate::RenderError;
use crate::device::classify_dx_error;
use crate::icons::IconSurface;
use crate::icons_actions::IconPen;
use crate::painter::linear_gradient_brush;

const RED: ColorRgba = ColorRgba::new(0.918, 0.263, 0.208, 1.0);
const YELLOW: ColorRgba = ColorRgba::new(0.984, 0.737, 0.020, 1.0);
const GREEN: ColorRgba = ColorRgba::new(0.204, 0.659, 0.325, 1.0);
const BLUE: ColorRgba = ColorRgba::new(0.259, 0.522, 0.957, 1.0);
/// Claude 的陶土色。
const CLAY: ColorRgba = ColorRgba::new(0.851, 0.467, 0.341, 1.0);

/// 本模組支援的服務圖示名稱。
#[must_use]
pub(crate) fn is_service_icon(name: &str) -> bool {
    matches!(
        name.strip_suffix("-mono").unwrap_or(name),
        "claude" | "openai" | "gemini" | "antigravity" | "openrouter"
    )
}

/// 繪製服務圖示；名稱不屬於本模組時回傳 `false`。
pub(crate) unsafe fn draw_service_icon(
    pen: &IconPen<'_>,
    name: &str,
    color: ColorRgba,
    surface: IconSurface,
) -> Result<bool, RenderError> {
    let (name, surface) = match name.strip_suffix("-mono") {
        // 單色與高對比是同一種畫法
        Some(base) => (
            base,
            IconSurface {
                high_contrast: true,
                ..surface
            },
        ),
        None => (name, surface),
    };
    // SAFETY: 呼叫端位於有效 Direct2D 繪製階段。
    unsafe {
        match name {
            "claude" => draw_claude(pen, color, surface)?,
            "openai" => draw_openai(pen)?,
            "gemini" => draw_gemini(pen, color, surface)?,
            "antigravity" => draw_antigravity(pen, color, surface)?,
            "openrouter" => draw_openrouter(pen)?,
            _ => return Ok(false),
        }
    }
    Ok(true)
}

/// 半徑倍率座標換成裝置座標。
fn at(pen: &IconPen<'_>, (x, y): (f32, f32)) -> Vector2 {
    Vector2 {
        X: pen.cx + pen.r * x,
        Y: pen.cy + pen.r * y,
    }
}

fn stop(position: f32, color: ColorRgba, alpha: f32) -> D2D1_GRADIENT_STOP {
    D2D1_GRADIENT_STOP {
        position,
        color: D2D1_COLOR_F {
            r: color.r,
            g: color.g,
            b: color.b,
            a: color.a * alpha,
        },
    }
}

/// 以多色漸層填滿路徑；高對比時改用呼叫端的單色筆刷。
unsafe fn fill_gradient(
    pen: &IconPen<'_>,
    path: &ID2D1PathGeometry,
    stops: &[D2D1_GRADIENT_STOP],
    from: (f32, f32),
    to: (f32, f32),
) {
    let (from, to) = (at(pen, from), at(pen, to));
    // SAFETY: 筆刷與路徑屬於同一裝置，呼叫端位於有效繪製階段。
    unsafe {
        if let Some(brush) = linear_gradient_brush(pen.ctx, stops, (from.X, from.Y), (to.X, to.Y)) {
            pen.ctx.FillGeometry(path, &brush, None);
        } else {
            pen.ctx.FillGeometry(path, pen.brush, None);
        }
    }
}

/// 放射狀的手繪光芒：十一道長短不一的圓頭短線。
unsafe fn draw_claude(
    pen: &IconPen<'_>,
    color: ColorRgba,
    surface: IconSurface,
) -> Result<(), RenderError> {
    const RAYS: [(f32, f32); 11] = [
        (-92.0, 0.98),
        (-58.0, 0.92),
        (-27.0, 0.98),
        (4.0, 0.94),
        (36.0, 0.98),
        (66.0, 0.92),
        (97.0, 0.98),
        (130.0, 0.95),
        (161.0, 0.90),
        (194.0, 0.98),
        (228.0, 0.95),
    ];
    let color = if surface.high_contrast { color } else { CLAY };
    // SAFETY: 筆刷於本區塊建立並立即使用。
    unsafe {
        let brush = crate::icons::make_brush(pen.ctx, color)?;
        for (deg, length) in RAYS {
            let (sin, cos) = deg.to_radians().sin_cos();
            pen.ctx.DrawLine(
                at(pen, (cos * 0.10, sin * 0.10)),
                at(pen, (cos * length, sin * length)),
                &brush,
                (pen.r * 0.17).max(1.0),
                pen.stroke,
            );
        }
    }
    Ok(())
}

/// 六股互相扣住的圓角線條，中央留出六角形。
unsafe fn draw_openai(pen: &IconPen<'_>) -> Result<(), RenderError> {
    const STRAND: [(f32, f32); 5] = [
        (-0.36, 0.20),
        (-0.36, -0.56),
        (0.10, -0.96),
        (0.66, -0.64),
        (0.66, -0.26),
    ];
    /// 轉角圓弧的起訖點距離頂點的長度
    const CORNER: f32 = 0.30;
    let toward = |from: (f32, f32), to: (f32, f32)| {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let t = (CORNER / dx.hypot(dy).max(0.001)).min(0.5);
        (from.0 + dx * t, from.1 + dy * t)
    };
    // SAFETY: 路徑於本區塊建立、關閉並立即描線。
    unsafe {
        let path = pen
            .gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("openai icon", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("openai icon open", &e))?;
        for step in 0..6_u8 {
            let (sin, cos) = (f32::from(step) * std::f32::consts::FRAC_PI_3).sin_cos();
            let rotate = |(x, y): (f32, f32)| at(pen, (x * cos - y * sin, x * sin + y * cos));
            sink.BeginFigure(rotate(STRAND[0]), D2D1_FIGURE_BEGIN_HOLLOW);
            for corner in STRAND.windows(3) {
                sink.AddLine(rotate(toward(corner[1], corner[0])));
                sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
                    point1: rotate(corner[1]),
                    point2: rotate(toward(corner[1], corner[2])),
                });
            }
            sink.AddLine(rotate(STRAND[4]));
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
        }
        sink.Close()
            .map_err(|e| classify_dx_error("openai icon close", &e))?;
        pen.ctx
            .DrawGeometry(&path, pen.brush, (pen.r * 0.125).max(0.95), pen.stroke);
    }
    Ok(())
}

/// 四角星：上紅、右藍、下綠、左黃，往中央混合。
unsafe fn draw_gemini(
    pen: &IconPen<'_>,
    color: ColorRgba,
    surface: IconSurface,
) -> Result<(), RenderError> {
    const TIPS: [(f32, f32); 4] = [(0.0, -1.04), (1.04, 0.0), (0.0, 1.04), (-1.04, 0.0)];
    // SAFETY: 路徑於本區塊建立、關閉並立即填色。
    unsafe {
        let path = pen
            .gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("gemini icon", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("gemini icon open", &e))?;
        sink.BeginFigure(at(pen, TIPS[0]), D2D1_FIGURE_BEGIN_FILLED);
        for step in 0..4 {
            let (from, to) = (TIPS[step], TIPS[(step + 1) % 4]);
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: at(
                    pen,
                    (from.0 * 0.42 + to.0 * 0.06, from.1 * 0.42 + to.1 * 0.06),
                ),
                point2: at(
                    pen,
                    (from.0 * 0.06 + to.0 * 0.42, from.1 * 0.06 + to.1 * 0.42),
                ),
                point3: at(pen, to),
            });
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()
            .map_err(|e| classify_dx_error("gemini icon close", &e))?;
        if surface.high_contrast {
            pen.ctx.FillGeometry(&path, pen.brush, None);
            return Ok(());
        }
        let alpha = color.a;
        let across = [stop(0.10, YELLOW, alpha), stop(0.48, BLUE, alpha)];
        fill_gradient(pen, &path, &across, (-1.0, 0.0), (1.0, 0.0));
        let down = [
            stop(0.12, RED, alpha),
            stop(0.46, RED, 0.0),
            stop(0.56, GREEN, 0.0),
            stop(0.88, GREEN, alpha),
        ];
        fill_gradient(pen, &path, &down, (0.0, -1.0), (0.0, 1.0));
    }
    Ok(())
}

/// 拱形：頂端暖色，往兩腳漸變為藍色。
unsafe fn draw_antigravity(
    pen: &IconPen<'_>,
    color: ColorRgba,
    surface: IconSurface,
) -> Result<(), RenderError> {
    // SAFETY: 路徑於本區塊建立、關閉並立即填色。
    unsafe {
        let path = pen
            .gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("antigravity icon", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("antigravity icon open", &e))?;
        let curve = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| {
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: at(pen, a),
                point2: at(pen, b),
                point3: at(pen, c),
            });
        };
        // 外緣：左腳 → 拱頂 → 右腳
        sink.BeginFigure(at(pen, (-0.98, 0.84)), D2D1_FIGURE_BEGIN_FILLED);
        curve((-0.52, 0.52), (-0.52, -0.94), (0.0, -0.94));
        curve((0.52, -0.94), (0.52, 0.52), (0.98, 0.84));
        // 右腳圓角後沿內緣回到左腳
        curve((1.02, 0.98), (0.80, 0.98), (0.68, 0.86));
        curve((0.40, 0.56), (0.30, 0.18), (0.0, 0.18));
        curve((-0.30, 0.18), (-0.40, 0.56), (-0.68, 0.86));
        curve((-0.80, 0.98), (-1.02, 0.98), (-0.98, 0.84));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()
            .map_err(|e| classify_dx_error("antigravity icon close", &e))?;
        if surface.high_contrast {
            pen.ctx.FillGeometry(&path, pen.brush, None);
            return Ok(());
        }
        let alpha = color.a;
        let stops = [
            stop(0.0, RED, alpha),
            stop(0.20, YELLOW, alpha),
            stop(0.40, GREEN, alpha),
            stop(0.62, BLUE, alpha),
        ];
        fill_gradient(pen, &path, &stops, (0.18, -0.94), (-0.18, 0.96));
    }
    Ok(())
}

/// 一條線分岔成上下兩個向右的箭頭。
unsafe fn draw_openrouter(pen: &IconPen<'_>) -> Result<(), RenderError> {
    // SAFETY: 路徑於本區塊建立、關閉並立即描線與填色。
    unsafe {
        let path = pen
            .gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("openrouter icon", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("openrouter icon open", &e))?;
        for side in [-1.0_f32, 1.0] {
            sink.BeginFigure(at(pen, (-0.92, 0.0)), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: at(pen, (-0.28, 0.0)),
                point2: at(pen, (-0.22, 0.50 * side)),
                point3: at(pen, (0.46, 0.50 * side)),
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
        }
        sink.Close()
            .map_err(|e| classify_dx_error("openrouter icon close", &e))?;
        pen.ctx
            .DrawGeometry(&path, pen.brush, (pen.r * 0.24).max(1.2), pen.stroke);
        for side in [-1.0_f32, 1.0] {
            let y = 0.50 * side;
            crate::icons::draw_filled_polygon(
                pen.ctx,
                pen.gpu,
                &[
                    at(pen, (0.36, y - 0.40)),
                    at(pen, (1.0, y)),
                    at(pen, (0.36, y + 0.40)),
                ],
                pen.brush,
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_service_icon;

    #[test]
    fn service_icons_are_reachable_by_name() {
        for name in ["claude", "openai", "gemini", "antigravity", "openrouter"] {
            assert!(is_service_icon(name));
            assert!(crate::icons::is_supported_icon(name));
        }
        assert!(!is_service_icon("cpu"));
    }
}
