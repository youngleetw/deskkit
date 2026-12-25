//! 家庭裝置與場景的圖示（燈、插座、風扇、掃地機…），與其他圖示相同的圓頭線條語言。

#![allow(unsafe_code)]

use crate::RenderError;
use crate::icons_actions::IconPen;
use crate::icons_time::{Curve, curve, line_to};

/// 本模組支援的圖示名稱。
pub(crate) const NAMES: [&str; 20] = [
    "home",
    "light",
    "plug",
    "switch",
    "fan",
    "heater",
    "purifier",
    "humidifier",
    "vacuum",
    "sensor",
    "device",
    "scene",
    "power",
    "leaf",
    "film",
    "book",
    "cup",
    "star",
    "day",
    "night",
];

/// 名稱是否屬於本模組。
pub(crate) fn is_home_icon(name: &str) -> bool {
    NAMES.contains(&name)
}

/// 以圓心為軸把一點轉 `degrees` 度。
fn turned((x, y): (f32, f32), degrees: f32) -> (f32, f32) {
    let (sin, cos) = degrees.to_radians().sin_cos();
    (x * cos - y * sin, x * sin + y * cos)
}

/// 五角星的十個頂點，從正上方開始。
fn star_points() -> [(f32, f32); 10] {
    std::array::from_fn(|at| {
        #[allow(clippy::cast_precision_loss)]
        let degrees = at as f32 * 36.0;
        let radius = if at % 2 == 0 { 0.84 } else { 0.38 };
        let (x, y) = turned((0.0, -radius), degrees);
        (x, y + 0.05)
    })
}

/// 繪製本模組的圖示；名稱不屬於本模組時回傳 `Ok(false)`。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
#[allow(clippy::too_many_lines)] // 每個圖示一段
pub(crate) unsafe fn draw_home_icon(pen: &IconPen<'_>, name: &str) -> Result<bool, RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段；以下僅呼叫繪製輔助函式。
    unsafe {
        match name {
            "home" => {
                let outline = [
                    line_to(0.0, -0.74),
                    line_to(0.82, -0.04),
                    line_to(0.60, -0.04),
                    line_to(0.60, 0.56),
                    [(0.60, 0.68), (0.54, 0.74), (0.42, 0.74)],
                    line_to(-0.42, 0.74),
                    [(-0.54, 0.74), (-0.60, 0.68), (-0.60, 0.56)],
                    line_to(-0.60, -0.04),
                ];
                curve(pen, (-0.82, -0.04), &outline, true, false)?;
                let door = [
                    line_to(-0.18, 0.28),
                    line_to(0.18, 0.28),
                    line_to(0.18, 0.74),
                ];
                curve(pen, (-0.18, 0.74), &door, false, false)?;
            }
            "light" => {
                let bulb = [
                    [(-0.24, 0.16), (-0.54, 0.02), (-0.54, -0.32)],
                    [(-0.54, -0.64), (-0.30, -0.86), (0.0, -0.86)],
                    [(0.30, -0.86), (0.54, -0.64), (0.54, -0.32)],
                    [(0.54, 0.02), (0.24, 0.16), (0.24, 0.42)],
                ];
                curve(pen, (-0.24, 0.42), &bulb, true, false)?;
                pen.line(-0.22, 0.64, 0.22, 0.64);
                pen.line(-0.10, 0.84, 0.10, 0.84);
            }
            "plug" => {
                pen.line(-0.26, -0.84, -0.26, -0.40);
                pen.line(0.26, -0.84, 0.26, -0.40);
                let body = [
                    line_to(0.54, -0.40),
                    line_to(0.54, -0.10),
                    [(0.54, 0.22), (0.32, 0.40), (0.0, 0.40)],
                    [(-0.32, 0.40), (-0.54, 0.22), (-0.54, -0.10)],
                ];
                curve(pen, (-0.54, -0.40), &body, true, false)?;
                pen.line(0.0, 0.40, 0.0, 0.84);
            }
            "switch" => {
                pen.round_rect(-0.62, -0.82, 0.62, 0.82, 0.24, false);
                pen.round_rect(-0.24, -0.42, 0.24, 0.42, 0.14, false);
                pen.line(-0.24, 0.0, 0.24, 0.0);
            }
            "fan" => {
                for turn in [0.0, 120.0, 240.0] {
                    let at = |x, y| turned((x, y), turn);
                    let blade: [Curve; 3] = [
                        [at(-0.34, -0.36), at(-0.36, -0.86), at(0.04, -0.86)],
                        [at(0.44, -0.86), at(0.46, -0.48), at(0.20, -0.32)],
                        [at(0.12, -0.26), at(0.10, -0.22), at(0.10, -0.14)],
                    ];
                    curve(pen, at(-0.10, -0.14), &blade, false, false)?;
                }
                pen.dot(0.0, 0.0, 0.13);
            }
            "heater" => {
                pen.round_rect(-0.80, -0.56, 0.80, 0.50, 0.18, false);
                for x in [-0.36, 0.0, 0.36] {
                    pen.line(x, -0.26, x, 0.20);
                }
                pen.line(-0.50, 0.50, -0.50, 0.76);
                pen.line(0.50, 0.50, 0.50, 0.76);
            }
            "purifier" => {
                pen.round_rect(-0.52, -0.84, 0.52, 0.84, 0.24, false);
                pen.arc_at(0.0, -0.28, 0.26, 0.0, 180.0)?;
                pen.arc_at(0.0, -0.28, 0.26, 180.0, 360.0)?;
                pen.line(-0.22, 0.24, 0.22, 0.24);
                pen.line(-0.22, 0.52, 0.22, 0.52);
            }
            "humidifier" => {
                let drop = [
                    [(-0.16, -0.62), (-0.60, -0.16), (-0.60, 0.24)],
                    [(-0.60, 0.60), (-0.34, 0.84), (0.0, 0.84)],
                    [(0.34, 0.84), (0.60, 0.60), (0.60, 0.24)],
                    [(0.60, -0.16), (0.16, -0.62), (0.0, -0.84)],
                ];
                curve(pen, (0.0, -0.84), &drop, true, false)?;
                pen.arc_at(0.0, 0.22, 0.32, 95.0, 165.0)?;
            }
            "vacuum" => {
                pen.arc(0.80, 0.0, 180.0)?;
                pen.arc(0.80, 180.0, 360.0)?;
                pen.arc_at(0.0, -0.10, 0.26, 0.0, 180.0)?;
                pen.arc_at(0.0, -0.10, 0.26, 180.0, 360.0)?;
                pen.line(-0.24, 0.48, 0.24, 0.48);
            }
            "sensor" => {
                let tube = [
                    line_to(-0.20, -0.62),
                    [(-0.20, -0.92), (0.20, -0.92), (0.20, -0.62)],
                    line_to(0.20, 0.16),
                    [(0.42, 0.28), (0.44, 0.48), (0.40, 0.60)],
                    [(0.28, 0.94), (-0.28, 0.94), (-0.40, 0.60)],
                    [(-0.44, 0.48), (-0.42, 0.28), (-0.20, 0.16)],
                ];
                curve(pen, (-0.20, 0.16), &tube, true, false)?;
                pen.line(0.0, -0.30, 0.0, 0.42);
                pen.dot(0.0, 0.50, 0.17);
            }
            "device" => {
                pen.round_rect(-0.76, -0.10, 0.76, 0.70, 0.22, false);
                pen.dot(-0.40, 0.30, 0.11);
                pen.line(0.02, 0.30, 0.42, 0.30);
                pen.line(0.0, -0.10, 0.0, -0.40);
                pen.arc_at(0.0, -0.34, 0.44, 215.0, 325.0)?;
            }
            "scene" => {
                // 兩張疊在一起的卡片
                pen.round_rect(-0.78, -0.34, 0.34, 0.78, 0.24, false);
                let behind = [
                    line_to(-0.34, -0.56),
                    [(-0.34, -0.70), (-0.24, -0.78), (-0.12, -0.78)],
                    line_to(0.56, -0.78),
                    [(0.70, -0.78), (0.78, -0.70), (0.78, -0.56)],
                    line_to(0.78, 0.12),
                    [(0.78, 0.24), (0.70, 0.34), (0.58, 0.34)],
                ];
                curve(pen, (-0.34, -0.50), &behind, false, false)?;
            }
            "power" => {
                pen.arc(0.70, -55.0, 90.0)?;
                pen.arc(0.70, 90.0, 235.0)?;
                pen.line(0.0, -0.84, 0.0, -0.10);
            }
            "leaf" => {
                let blade = [
                    [(-0.76, -0.40), (-0.10, -0.72), (0.76, -0.74)],
                    [(0.80, 0.20), (0.40, 0.70), (-0.08, 0.66)],
                    [(-0.40, 0.64), (-0.60, 0.44), (-0.60, 0.12)],
                ];
                curve(pen, (-0.60, 0.12), &blade, true, false)?;
                pen.line(-0.76, 0.82, 0.20, -0.14);
            }
            "film" => {
                pen.round_rect(-0.82, -0.62, 0.82, 0.62, 0.20, false);
                pen.triangle([(-0.22, -0.30), (0.34, 0.0), (-0.22, 0.30)])?;
            }
            "book" => {
                pen.line(0.0, -0.50, 0.0, 0.70);
                for side in [-1.0_f32, 1.0] {
                    let page = [
                        [
                            (0.20 * side, -0.68),
                            (0.48 * side, -0.72),
                            (0.82 * side, -0.68),
                        ],
                        line_to(0.82 * side, 0.50),
                        [(0.48 * side, 0.46), (0.20 * side, 0.50), (0.0, 0.70)],
                    ];
                    curve(pen, (0.0, -0.50), &page, false, false)?;
                }
            }
            "cup" => {
                let mug = [
                    line_to(0.42, -0.34),
                    line_to(0.42, 0.40),
                    [(0.42, 0.62), (0.28, 0.76), (0.06, 0.76)],
                    line_to(-0.34, 0.76),
                    [(-0.56, 0.76), (-0.70, 0.62), (-0.70, 0.40)],
                ];
                curve(pen, (-0.70, -0.34), &mug, true, false)?;
                let handle = [[(0.92, -0.24), (0.92, 0.40), (0.42, 0.34)]];
                curve(pen, (0.42, -0.16), &handle, false, false)?;
                pen.line(-0.34, -0.80, -0.34, -0.60);
                pen.line(0.06, -0.80, 0.06, -0.60);
            }
            "star" => {
                let [first, rest @ ..] = star_points();
                let edges = rest.map(|(x, y)| line_to(x, y));
                curve(pen, first, &edges, true, false)?;
            }
            "day" => {
                pen.arc(0.36, 0.0, 180.0)?;
                pen.arc(0.36, 180.0, 360.0)?;
                for turn in 0..8_u8 {
                    let at = |y| turned((0.0, y), f32::from(turn) * 45.0);
                    let (from, to) = (at(-0.64), at(-0.84));
                    pen.line(from.0, from.1, to.0, to.1);
                }
            }
            "night" => {
                let moon = [
                    [(-0.42, -0.62), (-0.78, -0.26), (-0.78, 0.16)],
                    [(-0.78, 0.56), (-0.46, 0.82), (-0.08, 0.82)],
                    [(0.34, 0.82), (0.66, 0.56), (0.78, 0.22)],
                    [(0.26, 0.42), (-0.34, 0.06), (-0.08, -0.74)],
                ];
                curve(pen, (-0.08, -0.74), &moon, true, false)?;
            }
            _ => return Ok(false),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_is_a_supported_icon() {
        for name in NAMES {
            assert!(crate::icons::is_supported_icon(name), "{name}");
        }
        assert!(!is_home_icon("bell"));
    }
}
