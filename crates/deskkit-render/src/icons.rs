//! Apple SF Symbols 風格圓潤向量圖示繪製引擎（純 Direct2D 圓頭路徑，零點陣失真、零 Emoji 缺字）。
//!
//! 支援小工具透過：
//! - `UiNode::Button { icon: Some("play" | "pause" | "vol_down" | ...), .. }`
//! - `UiNode::Image { asset_id: "icon:<name>", .. }`
//! - 行內標記語法 `"[cpu]"`、`"[mouse] MX Master 3S"`、`"[clock] 台北"`
//!
//! 以極簡視覺圖形取代冗長文字。

#![allow(unsafe_code)]

use deskkit_common::ColorRgba;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL, D2D1_ELLIPSE, D2D1_ROUNDED_RECT,
    D2D1_SWEEP_DIRECTION_CLOCKWISE, ID2D1DeviceContext, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows_numerics::Vector2;

use crate::RenderError;
use crate::device::{SharedGpuDevice, classify_dx_error};

/// 解析行內圖示前綴（如 `"[mouse] MX Master 3S"` -> `(Some("mouse"), "MX Master 3S")`）。
#[must_use]
pub fn split_inline_icon(raw: &str) -> (Option<&str>, &str) {
    let trimmed = raw.trim_start();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((icon_name, after)) = rest.split_once(']') {
            let name = icon_name.trim();
            if is_supported_icon(name) {
                return (Some(name), after.trim_start());
            }
        }
    }
    (None, raw)
}

/// 檢查名稱是否為內建支援之圓潤向量圖示。
#[must_use]
pub fn is_supported_icon(name: &str) -> bool {
    matches!(
        name,
        "cpu"
            | "gpu"
            | "ram"
            | "wifi"
            | "ethernet"
            | "down"
            | "up"
            | "drive"
            | "battery"
            | "bolt"
            | "mouse"
            | "keyboard"
            | "headset"
            | "gamepad"
            | "clock"
            | "moon"
            | "flame"
            | "coffee"
            | "play"
            | "pause"
            | "speaker"
            | "speaker_mute"
            | "vol_down"
            | "vol_up"
            | "checklist"
            | "check"
            | "circle"
            | "uptime"
            | "calendar"
            | "spark"
            | "devices"
            | "laptop"
            | "sun"
            | "cloud"
            | "cloud_sun"
            | "rain"
            | "snow"
            | "storm"
            | "wind"
            | "music"
            | "prev"
            | "next"
    ) || crate::icons_actions::is_action_icon(name)
}

/// 在指定矩形範圍內置中繪製圓潤 SF Symbols 風格 Direct2D 向量圖示。
///
/// # Errors
/// 建立 Direct2D 筆刷或向量路徑失敗時回傳 [`RenderError`]。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::many_single_char_names
)]
pub unsafe fn draw_vector_icon(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    round_stroke: Option<&ID2D1StrokeStyle>,
    name: &str,
    rect: D2D_RECT_F,
    color: ColorRgba,
) -> Result<(), RenderError> {
    let w = (rect.right - rect.left).max(1.0);
    let h = (rect.bottom - rect.top).max(1.0);
    let s = w.min(h);
    let cx = rect.left + w * 0.5;
    let cy = rect.top + h * 0.5;
    let r = s * 0.44;
    let sw = (s * 0.115).clamp(1.35, 2.5);

    // SAFETY: 呼叫端確保位於有效 Direct2D 繪製階段。
    unsafe {
        let brush = make_brush(ctx, color)?;
        let soft_brush = make_brush(
            ctx,
            ColorRgba::new(color.r, color.g, color.b, color.a * 0.24),
        )?;
        let pen = crate::icons_actions::IconPen {
            ctx,
            gpu,
            stroke: round_stroke,
            brush: &brush,
            cx,
            cy,
            r,
            sw,
        };
        if crate::icons_actions::draw_action_icon(&pen, name)? {
            return Ok(());
        }
        if crate::icons_weather::draw_weather_icon(&pen, name, color.a)? {
            return Ok(());
        }

        match name {
            "gpu" => {
                // Apple 風格圓角獨立顯示卡輪廓 + 雙散熱風扇環 + 底部 PCIe 金手指
                let card = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.92,
                        top: cy - r * 0.56,
                        right: cx + r * 0.92,
                        bottom: cy + r * 0.44,
                    },
                    radiusX: r * 0.24,
                    radiusY: r * 0.24,
                };
                ctx.FillRoundedRectangle(&raw const card, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const card, &brush, sw, round_stroke);
                for fan_x in [cx - r * 0.38, cx + r * 0.36] {
                    let fan = D2D1_ELLIPSE {
                        point: Vector2 {
                            X: fan_x,
                            Y: cy - r * 0.06,
                        },
                        radiusX: r * 0.24,
                        radiusY: r * 0.24,
                    };
                    ctx.DrawEllipse(&raw const fan, &brush, sw * 0.85, round_stroke);
                    let hub = D2D1_ELLIPSE {
                        point: fan.point,
                        radiusX: r * 0.07,
                        radiusY: r * 0.07,
                    };
                    ctx.FillEllipse(&raw const hub, &brush);
                }
                // 底部 PCIe 匯流排接腳
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.52,
                        Y: cy + r * 0.68,
                    },
                    Vector2 {
                        X: cx + r * 0.52,
                        Y: cy + r * 0.68,
                    },
                    &brush,
                    sw * 0.95,
                    round_stroke,
                );
            }
            "cpu" => {
                // 圓角晶片本體 + 四面圓頭接腳
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.62,
                        top: cy - r * 0.62,
                        right: cx + r * 0.62,
                        bottom: cy + r * 0.62,
                    },
                    radiusX: r * 0.26,
                    radiusY: r * 0.26,
                };
                ctx.FillRoundedRectangle(&raw const body, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, round_stroke);
                let core = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.22,
                        top: cy - r * 0.22,
                        right: cx + r * 0.22,
                        bottom: cy + r * 0.22,
                    },
                    radiusX: r * 0.10,
                    radiusY: r * 0.10,
                };
                ctx.FillRoundedRectangle(&raw const core, &brush);
                for offset in [-r * 0.26, r * 0.26] {
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + offset,
                            Y: cy - r * 0.96,
                        },
                        Vector2 {
                            X: cx + offset,
                            Y: cy - r * 0.66,
                        },
                        &brush,
                        sw * 0.85,
                        round_stroke,
                    );
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + offset,
                            Y: cy + r * 0.66,
                        },
                        Vector2 {
                            X: cx + offset,
                            Y: cy + r * 0.96,
                        },
                        &brush,
                        sw * 0.85,
                        round_stroke,
                    );
                    ctx.DrawLine(
                        Vector2 {
                            X: cx - r * 0.96,
                            Y: cy + offset,
                        },
                        Vector2 {
                            X: cx - r * 0.66,
                            Y: cy + offset,
                        },
                        &brush,
                        sw * 0.85,
                        round_stroke,
                    );
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + r * 0.66,
                            Y: cy + offset,
                        },
                        Vector2 {
                            X: cx + r * 0.96,
                            Y: cy + offset,
                        },
                        &brush,
                        sw * 0.85,
                        round_stroke,
                    );
                }
            }
            "ram" => {
                // 圓角記憶體模組 + 3 顆圓角顆粒
                let bar = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.92,
                        top: cy - r * 0.50,
                        right: cx + r * 0.92,
                        bottom: cy + r * 0.42,
                    },
                    radiusX: r * 0.24,
                    radiusY: r * 0.24,
                };
                ctx.FillRoundedRectangle(&raw const bar, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const bar, &brush, sw, round_stroke);
                for ox in [-r * 0.46, 0.0, r * 0.46] {
                    let chip = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: cx + ox - r * 0.14,
                            top: cy - r * 0.22,
                            right: cx + ox + r * 0.14,
                            bottom: cy + r * 0.14,
                        },
                        radiusX: r * 0.06,
                        radiusY: r * 0.06,
                    };
                    ctx.FillRoundedRectangle(&raw const chip, &brush);
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + ox,
                            Y: cy + r * 0.46,
                        },
                        Vector2 {
                            X: cx + ox,
                            Y: cy + r * 0.78,
                        },
                        &brush,
                        sw * 0.85,
                        round_stroke,
                    );
                }
            }
            "wifi" => {
                // 三層圓潤 Wi-Fi 弧線 + 底部圓點
                let dot = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx,
                        Y: cy + r * 0.62,
                    },
                    radiusX: sw * 0.75,
                    radiusY: sw * 0.75,
                };
                ctx.FillEllipse(&raw const dot, &brush);
                for rad in [r * 0.52, r * 0.92, r * 1.32] {
                    draw_wifi_arc(ctx, gpu, round_stroke, cx, cy + r * 0.62, rad, sw, &brush)?;
                }
            }
            "ethernet" => {
                // 簡約圓潤網路連線節點
                let globe = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * 0.84,
                    radiusY: r * 0.84,
                };
                ctx.FillEllipse(&raw const globe, &soft_brush);
                ctx.DrawEllipse(&raw const globe, &brush, sw, round_stroke);
                let inner = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * 0.40,
                    radiusY: r * 0.84,
                };
                ctx.DrawEllipse(&raw const inner, &brush, sw * 0.8, round_stroke);
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.82,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx + r * 0.82,
                        Y: cy,
                    },
                    &brush,
                    sw * 0.8,
                    round_stroke,
                );
            }
            "down" => {
                ctx.DrawLine(
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.75,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy + r * 0.72,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.48,
                        Y: cy + r * 0.22,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy + r * 0.74,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx + r * 0.48,
                        Y: cy + r * 0.22,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy + r * 0.74,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
            }
            "up" => {
                ctx.DrawLine(
                    Vector2 {
                        X: cx,
                        Y: cy + r * 0.75,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.72,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.48,
                        Y: cy - r * 0.22,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.74,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx + r * 0.48,
                        Y: cy - r * 0.22,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.74,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
            }
            "drive" => {
                // Apple 風格圓潤 SSD 外接碟圖示
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.90,
                        top: cy - r * 0.56,
                        right: cx + r * 0.90,
                        bottom: cy + r * 0.56,
                    },
                    radiusX: r * 0.34,
                    radiusY: r * 0.34,
                };
                ctx.FillRoundedRectangle(&raw const body, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, round_stroke);
                let led = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx + r * 0.46,
                        Y: cy,
                    },
                    radiusX: sw * 0.72,
                    radiusY: sw * 0.72,
                };
                ctx.FillEllipse(&raw const led, &brush);
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.50,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx + r * 0.08,
                        Y: cy,
                    },
                    &brush,
                    sw * 0.9,
                    round_stroke,
                );
            }
            "battery" => {
                // Apple 圓角電池本體 + 右側電極凸起
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.92,
                        top: cy - r * 0.52,
                        right: cx + r * 0.72,
                        bottom: cy + r * 0.52,
                    },
                    radiusX: r * 0.28,
                    radiusY: r * 0.28,
                };
                ctx.FillRoundedRectangle(&raw const body, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, round_stroke);
                let fill = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.66,
                        top: cy - r * 0.26,
                        right: cx + r * 0.34,
                        bottom: cy + r * 0.26,
                    },
                    radiusX: r * 0.14,
                    radiusY: r * 0.14,
                };
                ctx.FillRoundedRectangle(&raw const fill, &brush);
                ctx.DrawLine(
                    Vector2 {
                        X: cx + r * 0.94,
                        Y: cy - r * 0.20,
                    },
                    Vector2 {
                        X: cx + r * 0.94,
                        Y: cy + r * 0.20,
                    },
                    &brush,
                    sw * 1.1,
                    round_stroke,
                );
            }
            "bolt" => {
                // 圓潤充電閃電
                let pts = [
                    Vector2 {
                        X: cx + r * 0.18,
                        Y: cy - r * 0.92,
                    },
                    Vector2 {
                        X: cx - r * 0.54,
                        Y: cy + r * 0.06,
                    },
                    Vector2 {
                        X: cx + r * 0.04,
                        Y: cy + r * 0.06,
                    },
                    Vector2 {
                        X: cx - r * 0.18,
                        Y: cy + r * 0.92,
                    },
                    Vector2 {
                        X: cx + r * 0.54,
                        Y: cy - r * 0.08,
                    },
                    Vector2 {
                        X: cx - r * 0.04,
                        Y: cy - r * 0.08,
                    },
                ];
                draw_filled_polygon(ctx, gpu, &pts, &brush)?;
            }
            "mouse" => {
                // Apple 無線滑鼠圓潤橢圓 + 滾輪點
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.58,
                        top: cy - r * 0.88,
                        right: cx + r * 0.58,
                        bottom: cy + r * 0.88,
                    },
                    radiusX: r * 0.56,
                    radiusY: r * 0.56,
                };
                ctx.FillRoundedRectangle(&raw const body, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, round_stroke);
                ctx.DrawLine(
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.46,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.14,
                    },
                    &brush,
                    sw * 1.05,
                    round_stroke,
                );
            }
            "keyboard" => {
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.95,
                        top: cy - r * 0.54,
                        right: cx + r * 0.95,
                        bottom: cy + r * 0.54,
                    },
                    radiusX: r * 0.24,
                    radiusY: r * 0.24,
                };
                ctx.FillRoundedRectangle(&raw const body, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, round_stroke);
                for kx in [-r * 0.46, 0.0, r * 0.46] {
                    let dot = D2D1_ELLIPSE {
                        point: Vector2 {
                            X: cx + kx,
                            Y: cy - r * 0.12,
                        },
                        radiusX: sw * 0.55,
                        radiusY: sw * 0.55,
                    };
                    ctx.FillEllipse(&raw const dot, &brush);
                }
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.36,
                        Y: cy + r * 0.22,
                    },
                    Vector2 {
                        X: cx + r * 0.36,
                        Y: cy + r * 0.22,
                    },
                    &brush,
                    sw * 0.9,
                    round_stroke,
                );
            }
            "headset" => {
                // Apple AirPods Max / 頭戴耳機圓潤弧線 + 雙耳罩
                draw_semicircle(
                    ctx,
                    gpu,
                    round_stroke,
                    cx,
                    cy + r * 0.08,
                    r * 0.72,
                    sw,
                    &brush,
                )?;
                for sx in [-r * 0.72, r * 0.72] {
                    let cup = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: cx + sx - r * 0.22,
                            top: cy + r * 0.02,
                            right: cx + sx + r * 0.22,
                            bottom: cy + r * 0.74,
                        },
                        radiusX: r * 0.20,
                        radiusY: r * 0.20,
                    };
                    ctx.FillRoundedRectangle(&raw const cup, &brush);
                }
            }
            "gamepad" => {
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.94,
                        top: cy - r * 0.54,
                        right: cx + r * 0.94,
                        bottom: cy + r * 0.54,
                    },
                    radiusX: r * 0.48,
                    radiusY: r * 0.48,
                };
                ctx.FillRoundedRectangle(&raw const body, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, round_stroke);
                // 左十字與右按鍵圓點
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.54,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx - r * 0.20,
                        Y: cy,
                    },
                    &brush,
                    sw * 0.85,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.37,
                        Y: cy - r * 0.17,
                    },
                    Vector2 {
                        X: cx - r * 0.37,
                        Y: cy + r * 0.17,
                    },
                    &brush,
                    sw * 0.85,
                    round_stroke,
                );
                for (dx, dy) in [(r * 0.30, -r * 0.10), (r * 0.50, r * 0.10)] {
                    let dot = D2D1_ELLIPSE {
                        point: Vector2 {
                            X: cx + dx,
                            Y: cy + dy,
                        },
                        radiusX: sw * 0.6,
                        radiusY: sw * 0.6,
                    };
                    ctx.FillEllipse(&raw const dot, &brush);
                }
            }
            "clock" | "uptime" => {
                let face = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * 0.84,
                    radiusY: r * 0.84,
                };
                ctx.FillEllipse(&raw const face, &soft_brush);
                ctx.DrawEllipse(&raw const face, &brush, sw, round_stroke);
                ctx.DrawLine(
                    Vector2 { X: cx, Y: cy },
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.48,
                    },
                    &brush,
                    sw * 0.95,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 { X: cx, Y: cy },
                    Vector2 {
                        X: cx + r * 0.36,
                        Y: cy + r * 0.22,
                    },
                    &brush,
                    sw * 0.95,
                    round_stroke,
                );
            }
            "moon" => {
                // Apple SF Symbols 風格真實新月（雙三次貝茲平滑弦月）
                if let Ok(path) = gpu.d2d_factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        let top = Vector2 {
                            X: cx + r * 0.12,
                            Y: cy - r * 0.82,
                        };
                        let bot = Vector2 {
                            X: cx + r * 0.78,
                            Y: cy + r * 0.42,
                        };
                        sink.BeginFigure(top, D2D1_FIGURE_BEGIN_FILLED);
                        // 外側飽滿圓弧（經左下方至底部尖角）
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx - r * 0.88,
                                Y: cy - r * 0.72,
                            },
                            point2: Vector2 {
                                X: cx - r * 0.92,
                                Y: cy + r * 0.92,
                            },
                            point3: bot,
                        });
                        // 內側凹月弧（自底部尖角回頂端尖角）
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx - r * 0.10,
                                Y: cy + r * 0.56,
                            },
                            point2: Vector2 {
                                X: cx - r * 0.36,
                                Y: cy - r * 0.30,
                            },
                            point3: top,
                        });
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        let _ = sink.Close();
                        ctx.FillGeometry(&path, &brush, None);
                    }
                }
            }
            "flame" => {
                // Apple SF Symbols 風格水滴火焰（平滑對稱貝茲外輪廓 + 內焰高光）
                if let Ok(path) = gpu.d2d_factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        let tip = Vector2 {
                            X: cx + r * 0.04,
                            Y: cy - r * 0.88,
                        };
                        let bot = Vector2 {
                            X: cx,
                            Y: cy + r * 0.84,
                        };
                        sink.BeginFigure(tip, D2D1_FIGURE_BEGIN_FILLED);
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx + r * 0.78,
                                Y: cy - r * 0.24,
                            },
                            point2: Vector2 {
                                X: cx + r * 0.82,
                                Y: cy + r * 0.74,
                            },
                            point3: bot,
                        });
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx - r * 0.82,
                                Y: cy + r * 0.74,
                            },
                            point2: Vector2 {
                                X: cx - r * 0.72,
                                Y: cy - r * 0.16,
                            },
                            point3: tip,
                        });
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        let _ = sink.Close();
                        ctx.FillGeometry(&path, &brush, None);
                    }
                }
                // 內焰柔和亮點
                let inner_col = ColorRgba::new(1.0, 1.0, 1.0, 0.34);
                let inner_brush = make_brush(ctx, inner_col)?;
                let core = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx,
                        Y: cy + r * 0.34,
                    },
                    radiusX: r * 0.24,
                    radiusY: r * 0.32,
                };
                ctx.FillEllipse(&raw const core, &inner_brush);
            }
            "coffee" => {
                // 圓潤休息咖啡杯
                let cup = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.76,
                        top: cy - r * 0.28,
                        right: cx + r * 0.44,
                        bottom: cy + r * 0.74,
                    },
                    radiusX: r * 0.32,
                    radiusY: r * 0.32,
                };
                ctx.FillRoundedRectangle(&raw const cup, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const cup, &brush, sw, round_stroke);
                let handle = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx + r * 0.54,
                        Y: cy + r * 0.16,
                    },
                    radiusX: r * 0.28,
                    radiusY: r * 0.28,
                };
                ctx.DrawEllipse(&raw const handle, &brush, sw * 0.9, round_stroke);
            }
            "play" => {
                // 圓角播放三角形
                let pts = [
                    Vector2 {
                        X: cx - r * 0.44,
                        Y: cy - r * 0.66,
                    },
                    Vector2 {
                        X: cx + r * 0.70,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx - r * 0.44,
                        Y: cy + r * 0.66,
                    },
                ];
                draw_filled_polygon(ctx, gpu, &pts, &brush)?;
            }
            "pause" => {
                for ox in [-r * 0.34, r * 0.34] {
                    let bar = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: cx + ox - r * 0.18,
                            top: cy - r * 0.62,
                            right: cx + ox + r * 0.18,
                            bottom: cy + r * 0.62,
                        },
                        radiusX: r * 0.16,
                        radiusY: r * 0.16,
                    };
                    ctx.FillRoundedRectangle(&raw const bar, &brush);
                }
            }
            "speaker" | "speaker_mute" => {
                // Apple Control Center 圓潤喇叭
                let cone = [
                    Vector2 {
                        X: cx - r * 0.82,
                        Y: cy - r * 0.28,
                    },
                    Vector2 {
                        X: cx - r * 0.34,
                        Y: cy - r * 0.28,
                    },
                    Vector2 {
                        X: cx + r * 0.14,
                        Y: cy - r * 0.68,
                    },
                    Vector2 {
                        X: cx + r * 0.14,
                        Y: cy + r * 0.68,
                    },
                    Vector2 {
                        X: cx - r * 0.34,
                        Y: cy + r * 0.28,
                    },
                    Vector2 {
                        X: cx - r * 0.82,
                        Y: cy + r * 0.28,
                    },
                ];
                draw_filled_polygon(ctx, gpu, &cone, &brush)?;
                if name == "speaker" {
                    draw_sound_wave(
                        ctx,
                        gpu,
                        round_stroke,
                        cx + r * 0.26,
                        cy,
                        r * 0.40,
                        sw,
                        &brush,
                    )?;
                    draw_sound_wave(
                        ctx,
                        gpu,
                        round_stroke,
                        cx + r * 0.26,
                        cy,
                        r * 0.70,
                        sw,
                        &brush,
                    )?;
                } else {
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + r * 0.38,
                            Y: cy - r * 0.32,
                        },
                        Vector2 {
                            X: cx + r * 0.88,
                            Y: cy + r * 0.32,
                        },
                        &brush,
                        sw,
                        round_stroke,
                    );
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + r * 0.88,
                            Y: cy - r * 0.32,
                        },
                        Vector2 {
                            X: cx + r * 0.38,
                            Y: cy + r * 0.32,
                        },
                        &brush,
                        sw,
                        round_stroke,
                    );
                }
            }
            "vol_down" => {
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.56,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx + r * 0.56,
                        Y: cy,
                    },
                    &brush,
                    sw * 1.15,
                    round_stroke,
                );
            }
            "vol_up" => {
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.56,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx + r * 0.56,
                        Y: cy,
                    },
                    &brush,
                    sw * 1.15,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx,
                        Y: cy - r * 0.56,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy + r * 0.56,
                    },
                    &brush,
                    sw * 1.15,
                    round_stroke,
                );
            }
            "checklist" => {
                let box_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.80,
                        top: cy - r * 0.80,
                        right: cx + r * 0.80,
                        bottom: cy + r * 0.80,
                    },
                    radiusX: r * 0.34,
                    radiusY: r * 0.34,
                };
                ctx.FillRoundedRectangle(&raw const box_rr, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const box_rr, &brush, sw, round_stroke);
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.36,
                        Y: cy + r * 0.02,
                    },
                    Vector2 {
                        X: cx - r * 0.08,
                        Y: cy + r * 0.30,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.08,
                        Y: cy + r * 0.30,
                    },
                    Vector2 {
                        X: cx + r * 0.40,
                        Y: cy - r * 0.28,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
            }
            "check" => {
                let el = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * 0.82,
                    radiusY: r * 0.82,
                };
                ctx.FillEllipse(&raw const el, &brush);
                let white = make_brush(ctx, ColorRgba::new(1.0, 1.0, 1.0, 0.96))?;
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.34,
                        Y: cy + r * 0.02,
                    },
                    Vector2 {
                        X: cx - r * 0.08,
                        Y: cy + r * 0.28,
                    },
                    &white,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.08,
                        Y: cy + r * 0.28,
                    },
                    Vector2 {
                        X: cx + r * 0.36,
                        Y: cy - r * 0.26,
                    },
                    &white,
                    sw,
                    round_stroke,
                );
            }
            "circle" => {
                let el = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * 0.78,
                    radiusY: r * 0.78,
                };
                ctx.DrawEllipse(&raw const el, &brush, sw, round_stroke);
            }
            "calendar" => {
                // macOS 行事曆向量圖示（頂部色條＋圓角外框＋日期格點）
                let body = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.82,
                        top: cy - r * 0.66,
                        right: cx + r * 0.82,
                        bottom: cy + r * 0.84,
                    },
                    radiusX: r * 0.28,
                    radiusY: r * 0.28,
                };
                ctx.FillRoundedRectangle(&raw const body, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const body, &brush, sw, round_stroke);
                // 頂部裝訂環
                for ox in [-r * 0.38, r * 0.38] {
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + ox,
                            Y: cy - r * 0.88,
                        },
                        Vector2 {
                            X: cx + ox,
                            Y: cy - r * 0.44,
                        },
                        &brush,
                        sw * 1.05,
                        round_stroke,
                    );
                }
                // 頂部橫分隔線
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.78,
                        Y: cy - r * 0.18,
                    },
                    Vector2 {
                        X: cx + r * 0.78,
                        Y: cy - r * 0.18,
                    },
                    &brush,
                    sw * 0.85,
                    round_stroke,
                );
                // 日期亮點
                let dot = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx,
                        Y: cy + r * 0.30,
                    },
                    radiusX: r * 0.20,
                    radiusY: r * 0.20,
                };
                ctx.FillEllipse(&raw const dot, &brush);
            }
            "spark" => {
                // Apple Intelligence / AI 訂閱風格四角星芒（平滑內凹貝茲星）
                if let Ok(path) = gpu.d2d_factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        let top = Vector2 {
                            X: cx,
                            Y: cy - r * 0.88,
                        };
                        let right = Vector2 {
                            X: cx + r * 0.88,
                            Y: cy,
                        };
                        let bottom = Vector2 {
                            X: cx,
                            Y: cy + r * 0.88,
                        };
                        let left = Vector2 {
                            X: cx - r * 0.88,
                            Y: cy,
                        };
                        let c = r * 0.16;
                        sink.BeginFigure(top, D2D1_FIGURE_BEGIN_FILLED);
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx + c,
                                Y: cy - c,
                            },
                            point2: Vector2 {
                                X: cx + c,
                                Y: cy - c,
                            },
                            point3: right,
                        });
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx + c,
                                Y: cy + c,
                            },
                            point2: Vector2 {
                                X: cx + c,
                                Y: cy + c,
                            },
                            point3: bottom,
                        });
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx - c,
                                Y: cy + c,
                            },
                            point2: Vector2 {
                                X: cx - c,
                                Y: cy + c,
                            },
                            point3: left,
                        });
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: Vector2 {
                                X: cx - c,
                                Y: cy - c,
                            },
                            point2: Vector2 {
                                X: cx - c,
                                Y: cy - c,
                            },
                            point3: top,
                        });
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        let _ = sink.Close();
                        ctx.FillGeometry(&path, &brush, None);
                    }
                }
            }
            "devices" => {
                // 連接裝置電量組合圖示（圓角手機/週邊＋無線波紋點）
                let main_dev = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.84,
                        top: cy - r * 0.64,
                        right: cx + r * 0.16,
                        bottom: cy + r * 0.72,
                    },
                    radiusX: r * 0.24,
                    radiusY: r * 0.24,
                };
                ctx.FillRoundedRectangle(&raw const main_dev, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const main_dev, &brush, sw, round_stroke);
                let side_dev = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx + r * 0.28,
                        top: cy - r * 0.22,
                        right: cx + r * 0.88,
                        bottom: cy + r * 0.72,
                    },
                    radiusX: r * 0.22,
                    radiusY: r * 0.22,
                };
                ctx.FillRoundedRectangle(&raw const side_dev, &brush);
            }
            "laptop" => {
                // 簡約筆電螢幕＋底座
                let screen = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.76,
                        top: cy - r * 0.62,
                        right: cx + r * 0.76,
                        bottom: cy + r * 0.32,
                    },
                    radiusX: r * 0.20,
                    radiusY: r * 0.20,
                };
                ctx.FillRoundedRectangle(&raw const screen, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const screen, &brush, sw, round_stroke);
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.92,
                        Y: cy + r * 0.56,
                    },
                    Vector2 {
                        X: cx + r * 0.92,
                        Y: cy + r * 0.56,
                    },
                    &brush,
                    sw * 1.25,
                    round_stroke,
                );
            }
            "sun" => {
                // Apple SF Symbols 晴天太陽（實心柔和核心 + 8 道圓頭光線）
                let core = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: r * 0.44,
                    radiusY: r * 0.44,
                };
                ctx.FillEllipse(&raw const core, &soft_brush);
                ctx.DrawEllipse(&raw const core, &brush, sw, None);
                for k in 0..8u8 {
                    let ang = f32::from(k) * std::f32::consts::FRAC_PI_4;
                    let (sa, ca) = ang.sin_cos();
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + r * 0.68 * ca,
                            Y: cy + r * 0.68 * sa,
                        },
                        Vector2 {
                            X: cx + r * 0.96 * ca,
                            Y: cy + r * 0.96 * sa,
                        },
                        &brush,
                        sw * 0.9,
                        round_stroke,
                    );
                }
            }
            "cloud" => {
                // 溫潤雙圓頂雲朵
                let base = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.88,
                        top: cy - r * 0.08,
                        right: cx + r * 0.88,
                        bottom: cy + r * 0.56,
                    },
                    radiusX: r * 0.32,
                    radiusY: r * 0.32,
                };
                let puff_l = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx - r * 0.22,
                        Y: cy - r * 0.14,
                    },
                    radiusX: r * 0.44,
                    radiusY: r * 0.44,
                };
                let puff_r = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx + r * 0.34,
                        Y: cy + r * 0.02,
                    },
                    radiusX: r * 0.32,
                    radiusY: r * 0.32,
                };
                ctx.FillRoundedRectangle(&raw const base, &soft_brush);
                ctx.FillEllipse(&raw const puff_l, &soft_brush);
                ctx.FillEllipse(&raw const puff_r, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const base, &brush, sw, None);
                ctx.DrawEllipse(&raw const puff_l, &brush, sw * 0.85, None);
            }
            "cloud_sun" => {
                // 晴時多雲（右上暖日 + 前景柔雲）
                let sun_c = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx + r * 0.34,
                        Y: cy - r * 0.32,
                    },
                    radiusX: r * 0.30,
                    radiusY: r * 0.30,
                };
                ctx.FillEllipse(&raw const sun_c, &soft_brush);
                ctx.DrawEllipse(&raw const sun_c, &brush, sw * 0.85, None);
                let base = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.84,
                        top: cy + r * 0.02,
                        right: cx + r * 0.64,
                        bottom: cy + r * 0.62,
                    },
                    radiusX: r * 0.30,
                    radiusY: r * 0.30,
                };
                let puff = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx - r * 0.18,
                        Y: cy - r * 0.04,
                    },
                    radiusX: r * 0.38,
                    radiusY: r * 0.36,
                };
                ctx.FillRoundedRectangle(&raw const base, &soft_brush);
                ctx.FillEllipse(&raw const puff, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const base, &brush, sw, None);
            }
            "rain" => {
                // 雲朵 + 三道斜雨絲
                let base = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.84,
                        top: cy - r * 0.42,
                        right: cx + r * 0.84,
                        bottom: cy + r * 0.14,
                    },
                    radiusX: r * 0.28,
                    radiusY: r * 0.28,
                };
                let puff = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx - r * 0.14,
                        Y: cy - r * 0.42,
                    },
                    radiusX: r * 0.36,
                    radiusY: r * 0.34,
                };
                ctx.FillRoundedRectangle(&raw const base, &soft_brush);
                ctx.FillEllipse(&raw const puff, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const base, &brush, sw, None);
                for dx in [-0.42_f32, 0.0, 0.42] {
                    ctx.DrawLine(
                        Vector2 {
                            X: cx + r * dx,
                            Y: cy + r * 0.36,
                        },
                        Vector2 {
                            X: cx + r * (dx - 0.14),
                            Y: cy + r * 0.84,
                        },
                        &brush,
                        sw * 0.9,
                        round_stroke,
                    );
                }
            }
            "storm" => {
                // 雷雨雲 + 中央閃電
                let base = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - r * 0.84,
                        top: cy - r * 0.48,
                        right: cx + r * 0.84,
                        bottom: cy + r * 0.08,
                    },
                    radiusX: r * 0.28,
                    radiusY: r * 0.28,
                };
                ctx.FillRoundedRectangle(&raw const base, &soft_brush);
                ctx.DrawRoundedRectangle(&raw const base, &brush, sw, None);
                ctx.DrawLine(
                    Vector2 {
                        X: cx + r * 0.08,
                        Y: cy + r * 0.16,
                    },
                    Vector2 {
                        X: cx - r * 0.16,
                        Y: cy + r * 0.52,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.16,
                        Y: cy + r * 0.52,
                    },
                    Vector2 {
                        X: cx + r * 0.12,
                        Y: cy + r * 0.52,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx + r * 0.12,
                        Y: cy + r * 0.52,
                    },
                    Vector2 {
                        X: cx - r * 0.10,
                        Y: cy + r * 0.90,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
            }
            "snow" => {
                // 雪花六向晶體
                for k in 0..3u8 {
                    let ang = f32::from(k) * std::f32::consts::FRAC_PI_3;
                    let (sa, ca) = ang.sin_cos();
                    ctx.DrawLine(
                        Vector2 {
                            X: cx - r * 0.82 * ca,
                            Y: cy - r * 0.82 * sa,
                        },
                        Vector2 {
                            X: cx + r * 0.82 * ca,
                            Y: cy + r * 0.82 * sa,
                        },
                        &brush,
                        sw * 0.9,
                        round_stroke,
                    );
                }
            }
            "wind" => {
                // 兩道流暢微風線條
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.82,
                        Y: cy - r * 0.24,
                    },
                    Vector2 {
                        X: cx + r * 0.58,
                        Y: cy - r * 0.24,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.62,
                        Y: cy + r * 0.24,
                    },
                    Vector2 {
                        X: cx + r * 0.82,
                        Y: cy + r * 0.24,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
            }
            "music" => {
                // Apple Music 風格雙音符
                let note_l = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx - r * 0.40,
                        Y: cy + r * 0.48,
                    },
                    radiusX: r * 0.24,
                    radiusY: r * 0.18,
                };
                let note_r = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: cx + r * 0.36,
                        Y: cy + r * 0.34,
                    },
                    radiusX: r * 0.24,
                    radiusY: r * 0.18,
                };
                ctx.FillEllipse(&raw const note_l, &brush);
                ctx.FillEllipse(&raw const note_r, &brush);
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.18,
                        Y: cy + r * 0.44,
                    },
                    Vector2 {
                        X: cx - r * 0.18,
                        Y: cy - r * 0.52,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx + r * 0.58,
                        Y: cy + r * 0.30,
                    },
                    Vector2 {
                        X: cx + r * 0.58,
                        Y: cy - r * 0.66,
                    },
                    &brush,
                    sw,
                    round_stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.18,
                        Y: cy - r * 0.52,
                    },
                    Vector2 {
                        X: cx + r * 0.58,
                        Y: cy - r * 0.66,
                    },
                    &brush,
                    sw * 1.25,
                    round_stroke,
                );
            }
            "prev" => {
                // 上一首（左豎線 + 左向實心三角）
                ctx.DrawLine(
                    Vector2 {
                        X: cx - r * 0.56,
                        Y: cy - r * 0.46,
                    },
                    Vector2 {
                        X: cx - r * 0.56,
                        Y: cy + r * 0.46,
                    },
                    &brush,
                    sw * 1.15,
                    round_stroke,
                );
                let tri = [
                    Vector2 {
                        X: cx - r * 0.38,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx + r * 0.52,
                        Y: cy - r * 0.50,
                    },
                    Vector2 {
                        X: cx + r * 0.52,
                        Y: cy + r * 0.50,
                    },
                ];
                draw_filled_polygon(ctx, gpu, &tri, &brush)?;
            }
            "next" => {
                // 下一首（右向實心三角 + 右豎線）
                let tri = [
                    Vector2 {
                        X: cx + r * 0.38,
                        Y: cy,
                    },
                    Vector2 {
                        X: cx - r * 0.52,
                        Y: cy - r * 0.50,
                    },
                    Vector2 {
                        X: cx - r * 0.52,
                        Y: cy + r * 0.50,
                    },
                ];
                draw_filled_polygon(ctx, gpu, &tri, &brush)?;
                ctx.DrawLine(
                    Vector2 {
                        X: cx + r * 0.56,
                        Y: cy - r * 0.46,
                    },
                    Vector2 {
                        X: cx + r * 0.56,
                        Y: cy + r * 0.46,
                    },
                    &brush,
                    sw * 1.15,
                    round_stroke,
                );
            }
            _ => {}
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_wifi_arc(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    round_stroke: Option<&ID2D1StrokeStyle>,
    cx: f32,
    cy: f32,
    radius: f32,
    sw: f32,
    brush: &ID2D1SolidColorBrush,
) -> Result<(), RenderError> {
    let start_a = (-135.0_f32).to_radians();
    let end_a = (-45.0_f32).to_radians();
    let p1 = Vector2 {
        X: cx + radius * start_a.cos(),
        Y: cy + radius * start_a.sin(),
    };
    let p2 = Vector2 {
        X: cx + radius * end_a.cos(),
        Y: cy + radius * end_a.sin(),
    };
    // SAFETY: 建立圓潤弧線路徑並立即繪製。
    unsafe {
        let path = gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("wifi arc", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("wifi open", &e))?;
        sink.BeginFigure(p1, D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: p2,
            size: D2D_SIZE_F {
                width: radius,
                height: radius,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()
            .map_err(|e| classify_dx_error("wifi close", &e))?;
        ctx.DrawGeometry(&path, brush, sw, round_stroke);
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_semicircle(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    round_stroke: Option<&ID2D1StrokeStyle>,
    cx: f32,
    cy: f32,
    radius: f32,
    sw: f32,
    brush: &ID2D1SolidColorBrush,
) -> Result<(), RenderError> {
    let p1 = Vector2 {
        X: cx - radius,
        Y: cy,
    };
    let p2 = Vector2 {
        X: cx + radius,
        Y: cy,
    };
    // SAFETY: 建立半圓路徑並立即繪製。
    unsafe {
        let path = gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("semicircle", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("semicircle open", &e))?;
        sink.BeginFigure(p1, D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: p2,
            size: D2D_SIZE_F {
                width: radius,
                height: radius,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()
            .map_err(|e| classify_dx_error("semicircle close", &e))?;
        ctx.DrawGeometry(&path, brush, sw, round_stroke);
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_sound_wave(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    round_stroke: Option<&ID2D1StrokeStyle>,
    cx: f32,
    cy: f32,
    radius: f32,
    sw: f32,
    brush: &ID2D1SolidColorBrush,
) -> Result<(), RenderError> {
    let start_a = (-42.0_f32).to_radians();
    let end_a = (42.0_f32).to_radians();
    let p1 = Vector2 {
        X: cx + radius * start_a.cos(),
        Y: cy + radius * start_a.sin(),
    };
    let p2 = Vector2 {
        X: cx + radius * end_a.cos(),
        Y: cy + radius * end_a.sin(),
    };
    // SAFETY: 建立聲波弧線並立即繪製。
    unsafe {
        let path = gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("wave arc", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("wave open", &e))?;
        sink.BeginFigure(p1, D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: p2,
            size: D2D_SIZE_F {
                width: radius,
                height: radius,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()
            .map_err(|e| classify_dx_error("wave close", &e))?;
        ctx.DrawGeometry(&path, brush, sw * 0.9, round_stroke);
        Ok(())
    }
}

unsafe fn draw_filled_polygon(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    pts: &[Vector2],
    brush: &ID2D1SolidColorBrush,
) -> Result<(), RenderError> {
    if pts.len() < 3 {
        return Ok(());
    }
    // SAFETY: 建立封閉多邊形路徑並立即填色。
    unsafe {
        let path = gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("poly", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("poly open", &e))?;
        sink.BeginFigure(pts[0], D2D1_FIGURE_BEGIN_FILLED);
        for &pt in &pts[1..] {
            sink.AddLine(pt);
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()
            .map_err(|e| classify_dx_error("poly close", &e))?;
        ctx.FillGeometry(&path, brush, None);
        Ok(())
    }
}

unsafe fn make_brush(
    ctx: &ID2D1DeviceContext,
    c: ColorRgba,
) -> Result<ID2D1SolidColorBrush, RenderError> {
    // SAFETY: `ctx` 為有效 Direct2D 裝置內容。
    unsafe {
        ctx.CreateSolidColorBrush(
            &D2D1_COLOR_F {
                r: c.r,
                g: c.g,
                b: c.b,
                a: c.a,
            },
            None,
        )
        .map_err(|e| classify_dx_error("CreateSolidColorBrush(icon)", &e))
    }
}
