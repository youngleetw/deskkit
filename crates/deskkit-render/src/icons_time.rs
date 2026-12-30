//! 時間與相簿類圖示（旗子、鈴鐺、相片、垃圾桶、計時、番茄），與其他圖示相同的圓頭線條語言。

#![allow(unsafe_code)]

use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
};

use crate::RenderError;
use crate::device::classify_dx_error;
use crate::icons_actions::IconPen;

/// 四分之一圓的控制點比例，乘上計時圖示扇形的半徑。
const WEDGE: f32 = 0.552_3 * 0.48;

/// 本模組支援的圖示名稱。
pub(crate) fn is_time_icon(name: &str) -> bool {
    matches!(
        name,
        "minus"
            | "flag"
            | "bell"
            | "photo"
            | "trash"
            | "timer"
            | "tomato"
            | "switch_on"
            | "switch_off"
            | "note"
            | "bluetooth"
            | "hdr"
            | "brightness"
            | "open_out"
    ) || crate::icons_home::is_home_icon(name)
}

/// 半徑倍率座標的一段三次貝茲曲線（兩個控制點與終點）；三點相同時就是直線。
pub(crate) type Curve = [(f32, f32); 3];

pub(crate) const fn line_to(x: f32, y: f32) -> Curve {
    [(x, y), (x, y), (x, y)]
}

/// 畫一條連續的曲線；同一個幾何一次畫完，半透明的顏色在轉角不會疊出亮點。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
pub(crate) unsafe fn curve(
    pen: &IconPen<'_>,
    start: (f32, f32),
    curves: &[Curve],
    closed: bool,
    fill: bool,
) -> Result<(), RenderError> {
    // SAFETY: 路徑幾何於本區塊建立、關閉並立即繪製；筆刷與筆畫樣式由呼叫端保證有效。
    unsafe {
        let path = pen
            .gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("icon curve", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("icon curve open", &e))?;
        sink.BeginFigure(
            pen.pt(start.0, start.1),
            if fill {
                D2D1_FIGURE_BEGIN_FILLED
            } else {
                D2D1_FIGURE_BEGIN_HOLLOW
            },
        );
        for [a, b, end] in curves {
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: pen.pt(a.0, a.1),
                point2: pen.pt(b.0, b.1),
                point3: pen.pt(end.0, end.1),
            });
        }
        sink.EndFigure(if closed {
            D2D1_FIGURE_END_CLOSED
        } else {
            D2D1_FIGURE_END_OPEN
        });
        sink.Close()
            .map_err(|e| classify_dx_error("icon curve close", &e))?;
        if fill {
            pen.ctx.FillGeometry(&path, pen.brush, None);
        } else {
            pen.ctx.DrawGeometry(&path, pen.brush, pen.sw, pen.stroke);
        }
    }
    Ok(())
}

/// 繪製本模組的圖示；名稱不屬於本模組時回傳 `Ok(false)`。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
#[allow(clippy::too_many_lines)] // 每個圖示一段
pub(crate) unsafe fn draw_time_icon(pen: &IconPen<'_>, name: &str) -> Result<bool, RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段；以下僅呼叫繪製輔助函式。
    unsafe {
        match name {
            "minus" => pen.line(-0.62, 0.0, 0.62, 0.0),
            // 卡片上的開關由 `control_paint` 畫成控制項；其他地方只需要單色的外形
            "switch_on" | "switch_off" => {
                pen.round_rect(-0.92, -0.55, 0.92, 0.55, 0.55, false);
                let knob = if name == "switch_on" { 0.37 } else { -0.37 };
                pen.dot(knob, 0.0, 0.38);
            }
            "flag" => {
                pen.line(-0.52, -0.74, -0.52, 0.80);
                let cloth = [
                    line_to(0.62, -0.70),
                    line_to(0.32, -0.26),
                    line_to(0.62, 0.18),
                    line_to(-0.52, 0.18),
                ];
                curve(pen, (-0.52, -0.70), &cloth, false, false)?;
            }
            "bell" => {
                let body = [
                    [(-0.56, 0.24), (-0.52, 0.10), (-0.52, -0.16)],
                    [(-0.52, -0.50), (-0.30, -0.72), (0.0, -0.72)],
                    [(0.30, -0.72), (0.52, -0.50), (0.52, -0.16)],
                    [(0.52, 0.10), (0.56, 0.24), (0.74, 0.44)],
                ];
                curve(pen, (-0.74, 0.44), &body, true, false)?;
                pen.arc_at(0.0, 0.58, 0.22, 20.0, 160.0)?;
            }
            "photo" => {
                pen.round_rect(-0.84, -0.66, 0.84, 0.66, 0.22, false);
                pen.dot(0.38, -0.24, 0.14);
                let hills = [
                    line_to(-0.28, -0.10),
                    line_to(0.12, 0.34),
                    line_to(0.36, 0.12),
                    line_to(0.78, 0.48),
                ];
                curve(pen, (-0.78, 0.44), &hills, false, false)?;
            }
            "trash" => {
                pen.line(-0.70, -0.46, 0.70, -0.46);
                let lid = [
                    line_to(-0.20, -0.74),
                    line_to(0.20, -0.74),
                    line_to(0.26, -0.46),
                ];
                curve(pen, (-0.26, -0.46), &lid, false, false)?;
                let can = [
                    line_to(-0.46, 0.60),
                    [(-0.45, 0.72), (-0.38, 0.78), (-0.28, 0.78)],
                    line_to(0.28, 0.78),
                    [(0.38, 0.78), (0.45, 0.72), (0.46, 0.60)],
                    line_to(0.54, -0.46),
                ];
                curve(pen, (-0.54, -0.46), &can, false, false)?;
                pen.line(-0.15, -0.14, -0.13, 0.46);
                pen.line(0.15, -0.14, 0.13, 0.46);
            }
            // 右下角折起來的便條，加兩行字
            "note" => {
                let sheet = [
                    line_to(0.50, -0.74),
                    [(0.64, -0.74), (0.74, -0.64), (0.74, -0.50)],
                    line_to(0.74, 0.26),
                    line_to(0.26, 0.74),
                    line_to(-0.50, 0.74),
                    [(-0.64, 0.74), (-0.74, 0.64), (-0.74, 0.50)],
                    line_to(-0.74, -0.50),
                    [(-0.74, -0.64), (-0.64, -0.74), (-0.50, -0.74)],
                ];
                curve(pen, (-0.50, -0.74), &sheet, true, false)?;
                let fold = [line_to(0.26, 0.26), line_to(0.74, 0.26)];
                curve(pen, (0.26, 0.74), &fold, false, false)?;
                pen.line(-0.36, -0.32, 0.36, -0.32);
                pen.line(-0.36, 0.06, 0.02, 0.06);
            }
            "bluetooth" => {
                let rune = [
                    line_to(0.42, 0.42),
                    line_to(0.0, 0.84),
                    line_to(0.0, -0.84),
                    line_to(0.42, -0.42),
                    line_to(-0.42, 0.42),
                ];
                curve(pen, (-0.42, -0.42), &rune, false, false)?;
            }
            // 螢幕裡的一道亮光；只用一個實心圖形，小尺寸才不會糊成一團
            "hdr" => {
                pen.round_rect(-0.96, -0.82, 0.96, 0.58, 0.24, false);
                pen.line(-0.34, 0.90, 0.34, 0.90);
                let glint = [
                    [(0.08, -0.24), (0.12, -0.20), (0.50, -0.12)],
                    [(0.12, -0.04), (0.08, 0.00), (0.0, 0.38)],
                    [(-0.08, 0.00), (-0.12, -0.04), (-0.50, -0.12)],
                    [(-0.12, -0.20), (-0.08, -0.24), (0.0, -0.62)],
                ];
                curve(pen, (0.0, -0.62), &glint, true, true)?;
            }
            "brightness" => {
                pen.arc(0.36, 0.0, 180.0)?;
                pen.arc(0.36, 180.0, 360.0)?;
                for step in 0..8_u8 {
                    let (sin, cos) = (f32::from(step) * std::f32::consts::FRAC_PI_4).sin_cos();
                    pen.line(cos * 0.68, sin * 0.68, cos * 0.86, sin * 0.86);
                }
            }
            "open_out" => {
                pen.line(-0.56, 0.56, 0.52, -0.52);
                let head = [line_to(0.56, -0.56), line_to(0.56, 0.24)];
                curve(pen, (-0.24, -0.56), &head, false, false)?;
            }
            "timer" => {
                pen.arc(0.78, 0.0, 180.0)?;
                pen.arc(0.78, 180.0, 360.0)?;
                // 四分之一扇形（12 點到 3 點）
                let wedge = [
                    line_to(0.0, -0.48),
                    [(WEDGE, -0.48), (0.48, -WEDGE), (0.48, 0.0)],
                ];
                curve(pen, (0.0, 0.0), &wedge, true, true)?;
            }
            "tomato" => {
                let body = [
                    [(-0.52, -0.52), (-0.84, -0.26), (-0.84, 0.14)],
                    [(-0.84, 0.58), (-0.48, 0.82), (0.0, 0.82)],
                    [(0.48, 0.82), (0.84, 0.58), (0.84, 0.14)],
                    [(0.84, -0.26), (0.52, -0.52), (0.0, -0.40)],
                ];
                curve(pen, (0.0, -0.40), &body, true, false)?;
                let left = [[(-0.10, -0.66), (-0.26, -0.78), (-0.48, -0.78)]];
                let right = [[(0.10, -0.66), (0.26, -0.78), (0.48, -0.78)]];
                curve(pen, (0.0, -0.40), &left, false, false)?;
                curve(pen, (0.0, -0.40), &right, false, false)?;
            }
            _ => return crate::icons_home::draw_home_icon(pen, name),
        }
    }
    Ok(true)
}
