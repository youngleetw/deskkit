//! 天氣指標的線條圖示：體感（溫度計）、濕度（水滴）、降雨機率（雨傘）與風速（風線）。
//!
//! 全部以呼叫端的顏色單色描線：標籤旁的小圖示由小工具決定語意色，沒有資料時用三級灰，
//! 高對比模式自然沿用系統色。座標以圖示半徑為單位，14 DIP 時筆畫仍分得開。

#![allow(unsafe_code)]

use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
};
use windows_numerics::Vector2;

use crate::RenderError;
use crate::device::classify_dx_error;
use crate::icons_actions::IconPen;

type Point = (f32, f32);

/// 一段筆畫：直線到某點，或以兩個控制點畫曲線到某點。
enum Stroke {
    Line(Point),
    Curve(Point, Point, Point),
}

/// 本模組支援的圖示名稱。
#[must_use]
pub fn is_metric_icon(name: &str) -> bool {
    matches!(name, "thermometer" | "drop" | "umbrella" | "breeze")
}

/// 繪製天氣指標圖示；名稱不屬於本模組時回傳 `Ok(false)`。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
pub(crate) unsafe fn draw_metric_icon(pen: &IconPen<'_>, name: &str) -> Result<bool, RenderError> {
    use Stroke::{Curve, Line};
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        match name {
            "thermometer" => {
                // 圓頭玻璃管接圓球，中間是水銀柱
                let outline = [
                    Line((-0.27, -0.62)),
                    Curve((-0.27, -1.02), (0.27, -1.02), (0.27, -0.62)),
                    Line((0.27, 0.12)),
                    Curve((0.68, 0.40), (0.52, 0.94), (0.0, 0.94)),
                    Curve((-0.52, 0.94), (-0.68, 0.40), (-0.27, 0.12)),
                ];
                stroke_path(pen, (-0.27, 0.12), &outline, true)?;
                pen.dot(0.0, 0.50, 0.17);
                pen.line(0.0, 0.46, 0.0, -0.22);
            }
            "drop" => {
                let outline = [
                    Curve((0.14, -0.58), (0.64, -0.14), (0.64, 0.30)),
                    Curve((0.64, 1.12), (-0.64, 1.12), (-0.64, 0.30)),
                    Curve((-0.64, -0.14), (-0.14, -0.58), (0.0, -0.90)),
                ];
                stroke_path(pen, (0.0, -0.90), &outline, true)?;
            }
            "umbrella" => {
                let canopy = [
                    Curve((-0.84, -0.98), (0.84, -0.98), (0.90, 0.10)),
                    Line((-0.90, 0.10)),
                ];
                stroke_path(pen, (-0.90, 0.10), &canopy, true)?;
                pen.line(0.0, -0.94, 0.0, -0.74);
                let handle = [
                    Line((0.0, 0.62)),
                    Curve((0.0, 1.0), (-0.42, 1.0), (-0.42, 0.62)),
                ];
                stroke_path(pen, (0.0, 0.10), &handle, false)?;
            }
            "breeze" => {
                // 三道風，尾端往外捲
                let top = [
                    Line((0.16, -0.32)),
                    Curve((0.56, -0.32), (0.56, -0.90), (0.16, -0.90)),
                    Curve((0.02, -0.90), (-0.06, -0.82), (-0.08, -0.72)),
                ];
                stroke_path(pen, (-0.90, -0.32), &top, false)?;
                let middle = [
                    Line((0.58, 0.08)),
                    Curve((1.0, 0.08), (1.0, -0.52), (0.62, -0.52)),
                ];
                stroke_path(pen, (-0.90, 0.08), &middle, false)?;
                let bottom = [
                    Line((0.12, 0.46)),
                    Curve((0.48, 0.46), (0.48, 0.96), (0.12, 0.96)),
                ];
                stroke_path(pen, (-0.56, 0.46), &bottom, false)?;
            }
            _ => return Ok(false),
        }
    }
    Ok(true)
}

/// 從 `start` 依序描出 `strokes`。
unsafe fn stroke_path(
    pen: &IconPen<'_>,
    start: Point,
    strokes: &[Stroke],
    closed: bool,
) -> Result<(), RenderError> {
    let pt = |(x, y): Point| Vector2 {
        X: pen.cx + pen.r * x,
        Y: pen.cy + pen.r * y,
    };
    // SAFETY: 呼叫端位於有效繪製階段；路徑幾何於本區塊建立、關閉並立即描線。
    unsafe {
        let path = pen
            .gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("metric icon path", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("metric icon open", &e))?;
        sink.BeginFigure(pt(start), D2D1_FIGURE_BEGIN_HOLLOW);
        for stroke in strokes {
            match *stroke {
                Stroke::Line(end) => sink.AddLine(pt(end)),
                Stroke::Curve(c1, c2, end) => sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: pt(c1),
                    point2: pt(c2),
                    point3: pt(end),
                }),
            }
        }
        sink.EndFigure(if closed {
            D2D1_FIGURE_END_CLOSED
        } else {
            D2D1_FIGURE_END_OPEN
        });
        sink.Close()
            .map_err(|e| classify_dx_error("metric icon close", &e))?;
        pen.ctx.DrawGeometry(&path, pen.brush, pen.sw, pen.stroke);
    }
    Ok(())
}
