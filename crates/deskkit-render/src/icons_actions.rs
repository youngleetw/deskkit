//! 卡面動作圖示（重新整理、加號、鎖定、複製、設定、切換等），供純圖示按鈕使用。
//!
//! 與 `icons.rs` 相同的圓頭線條語言；獨立成檔以維持單一函式的可讀長度。

#![allow(unsafe_code)]

use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_ELLIPSE, D2D1_ROUNDED_RECT,
    D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE, ID2D1DeviceContext,
    ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows_numerics::Vector2;

use crate::RenderError;
use crate::device::{SharedGpuDevice, classify_dx_error};

/// 本模組支援的動作圖示名稱。
#[must_use]
pub fn is_action_icon(name: &str) -> bool {
    matches!(
        name,
        "plus"
            | "checkmark"
            | "refresh"
            | "reset"
            | "barometer"
            | "lock"
            | "copy"
            | "gear"
            | "chevron_right"
            | "chevron_left"
            | "close"
            | "monitor"
            | "chevron_down"
            | "swap"
            | "eye"
            | "eye_off"
            | "appearance"
            | "more"
            | "pencil"
            | "activity"
            | "link"
            | "folder"
            | "envelope"
            | "app_grid"
    ) || crate::icons_time::is_time_icon(name)
}

/// 單次圖示繪製所需的共用參數。
pub(crate) struct IconPen<'a> {
    pub ctx: &'a ID2D1DeviceContext,
    pub gpu: &'a SharedGpuDevice,
    pub stroke: Option<&'a ID2D1StrokeStyle>,
    pub brush: &'a ID2D1SolidColorBrush,
    pub cx: f32,
    pub cy: f32,
    pub r: f32,
    pub sw: f32,
}

impl<'a> IconPen<'a> {
    /// 以另一支筆刷建立相同幾何參數的畫筆。
    pub(crate) fn with_brush<'b>(&'b self, brush: &'b ID2D1SolidColorBrush) -> IconPen<'b>
    where
        'a: 'b,
    {
        IconPen {
            ctx: self.ctx,
            gpu: self.gpu,
            stroke: self.stroke,
            brush,
            cx: self.cx,
            cy: self.cy,
            r: self.r,
            sw: self.sw,
        }
    }

    pub(crate) fn pt(&self, x: f32, y: f32) -> Vector2 {
        Vector2 {
            X: self.cx + self.r * x,
            Y: self.cy + self.r * y,
        }
    }

    /// 以半徑倍率座標畫線。
    pub(crate) unsafe fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32) {
        // SAFETY: 呼叫端位於有效繪製階段；筆刷與筆畫樣式皆為有效 COM 物件。
        unsafe {
            self.ctx.DrawLine(
                self.pt(x1, y1),
                self.pt(x2, y2),
                self.brush,
                self.sw,
                self.stroke,
            );
        }
    }

    /// 以角度（度，順時針，0 為正右）畫圓弧。
    pub(crate) unsafe fn arc(
        &self,
        radius: f32,
        start_deg: f32,
        end_deg: f32,
    ) -> Result<(), RenderError> {
        // SAFETY: 由呼叫端保證位於有效繪製階段。
        unsafe { self.stroke_arc(radius, start_deg, end_deg, None, false) }
    }

    /// 圓弧加上弧端的箭頭（兩臂長 `arm`，向左與向上）；`mirror` 左右相反，成為逆時針。
    ///
    /// 同一個幾何一次畫完：半透明的顏色在交接處才不會疊出亮點。
    unsafe fn arc_arrow(
        &self,
        radius: f32,
        start_deg: f32,
        end_deg: f32,
        arm: f32,
        mirror: bool,
    ) -> Result<(), RenderError> {
        // SAFETY: 由呼叫端保證位於有效繪製階段。
        unsafe { self.stroke_arc(radius, start_deg, end_deg, Some(arm), mirror) }
    }

    unsafe fn stroke_arc(
        &self,
        radius: f32,
        start_deg: f32,
        end_deg: f32,
        arrow: Option<f32>,
        mirror: bool,
    ) -> Result<(), RenderError> {
        let rad = self.r * radius;
        let side = if mirror { -1.0 } else { 1.0 };
        let at = |deg: f32| Vector2 {
            X: self.cx + side * rad * deg.to_radians().cos(),
            Y: self.cy + rad * deg.to_radians().sin(),
        };
        // SAFETY: 路徑幾何於本區塊建立、關閉並立即繪製。
        unsafe {
            let path = self
                .gpu
                .d2d_factory
                .CreatePathGeometry()
                .map_err(|e| classify_dx_error("icon arc", &e))?;
            let sink = path
                .Open()
                .map_err(|e| classify_dx_error("icon arc open", &e))?;
            sink.BeginFigure(at(start_deg), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: at(end_deg),
                size: D2D_SIZE_F {
                    width: rad,
                    height: rad,
                },
                rotationAngle: 0.0,
                sweepDirection: if mirror {
                    D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
                } else {
                    D2D1_SWEEP_DIRECTION_CLOCKWISE
                },
                arcSize: if (end_deg - start_deg).abs() > 180.0 {
                    D2D1_ARC_SIZE_LARGE
                } else {
                    D2D1_ARC_SIZE_SMALL
                },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            if let Some(arm) = arrow {
                let tip = at(end_deg);
                let arm = self.r * arm;
                sink.BeginFigure(
                    Vector2 {
                        X: tip.X - side * arm,
                        Y: tip.Y,
                    },
                    D2D1_FIGURE_BEGIN_HOLLOW,
                );
                sink.AddLine(tip);
                sink.AddLine(Vector2 {
                    X: tip.X,
                    Y: tip.Y - arm,
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            sink.Close()
                .map_err(|e| classify_dx_error("icon arc close", &e))?;
            self.ctx
                .DrawGeometry(&path, self.brush, self.sw, self.stroke);
        }
        Ok(())
    }

    /// 實心三角形。
    pub(crate) unsafe fn triangle(&self, pts: [(f32, f32); 3]) -> Result<(), RenderError> {
        // SAFETY: 路徑幾何於本區塊建立、關閉並立即填色。
        unsafe {
            let path = self
                .gpu
                .d2d_factory
                .CreatePathGeometry()
                .map_err(|e| classify_dx_error("icon tri", &e))?;
            let sink = path
                .Open()
                .map_err(|e| classify_dx_error("icon tri open", &e))?;
            sink.BeginFigure(self.pt(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(self.pt(pts[1].0, pts[1].1));
            sink.AddLine(self.pt(pts[2].0, pts[2].1));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()
                .map_err(|e| classify_dx_error("icon tri close", &e))?;
            self.ctx.FillGeometry(&path, self.brush, None);
        }
        Ok(())
    }

    pub(crate) unsafe fn round_rect(
        &self,
        l: f32,
        t: f32,
        rt: f32,
        b: f32,
        radius: f32,
        fill: bool,
    ) {
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: self.cx + self.r * l,
                top: self.cy + self.r * t,
                right: self.cx + self.r * rt,
                bottom: self.cy + self.r * b,
            },
            radiusX: self.r * radius,
            radiusY: self.r * radius,
        };
        // SAFETY: 呼叫端位於有效繪製階段。
        unsafe {
            if fill {
                self.ctx.FillRoundedRectangle(&raw const rr, self.brush);
            } else {
                self.ctx
                    .DrawRoundedRectangle(&raw const rr, self.brush, self.sw, self.stroke);
            }
        }
    }

    pub(crate) unsafe fn dot(&self, x: f32, y: f32, radius: f32) {
        let el = D2D1_ELLIPSE {
            point: self.pt(x, y),
            radiusX: self.r * radius,
            radiusY: self.r * radius,
        };
        // SAFETY: 呼叫端位於有效繪製階段。
        unsafe { self.ctx.FillEllipse(&raw const el, self.brush) }
    }
}

/// 繪製動作圖示；名稱不屬於本模組時回傳 `Ok(false)`。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
#[allow(clippy::too_many_lines)] // 每個圖示一段
pub(crate) unsafe fn draw_action_icon(pen: &IconPen<'_>, name: &str) -> Result<bool, RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段；以下僅呼叫本模組的繪製輔助函式。
    unsafe {
        match name {
            "plus" => {
                pen.line(-0.62, 0.0, 0.62, 0.0);
                pen.line(0.0, -0.62, 0.0, 0.62);
            }
            "checkmark" => {
                // Apple SF Symbols checkmark：短邊與長邊在左下方圓角相接，視覺重心略偏下
                pen.line(-0.58, 0.04, -0.18, 0.46);
                pen.line(-0.18, 0.46, 0.60, -0.42);
            }
            "refresh" => {
                // Apple SF Symbols arrow.clockwise：順時針圓弧 + 弧端的 V 形箭頭
                pen.arc_arrow(0.68, 30.0, 315.0, 0.42, false)?;
            }
            "reset" => {
                // 回到起點：逆時針的弧，中間的點和「重新整理」一眼分開
                pen.arc_arrow(0.72, 45.0, 315.0, 0.42, true)?;
                pen.dot(0.0, 0.0, 0.20);
            }
            "barometer" => {
                // 圓錶面、上半圈刻度與指針
                pen.arc(0.86, 0.0, 180.0)?;
                pen.arc(0.86, 180.0, 360.0)?;
                for deg in [180.0_f32, 235.0, 0.0] {
                    let (sin, cos) = deg.to_radians().sin_cos();
                    pen.line(cos * 0.50, sin * 0.50, cos * 0.54, sin * 0.54);
                }
                pen.line(0.0, 0.18, 0.34, -0.40);
                pen.dot(0.0, 0.18, 0.18);
            }
            "lock" => {
                pen.round_rect(-0.58, -0.08, 0.58, 0.80, 0.20, true);
                pen.arc(0.36, 180.0, 360.0)?;
                pen.line(-0.36, 0.0, -0.36, -0.08);
                pen.line(0.36, 0.0, 0.36, -0.08);
            }
            "copy" => {
                pen.round_rect(-0.20, -0.20, 0.74, 0.78, 0.20, false);
                pen.line(-0.70, 0.30, -0.70, -0.56);
                pen.arc_corner()?;
                pen.line(-0.48, -0.76, 0.30, -0.76);
            }
            "gear" => draw_gear(pen),
            "chevron_right" => {
                pen.line(-0.26, -0.56, 0.30, 0.0);
                pen.line(0.30, 0.0, -0.26, 0.56);
            }
            "close" => {
                pen.line(-0.46, -0.46, 0.46, 0.46);
                pen.line(0.46, -0.46, -0.46, 0.46);
            }
            "monitor" => draw_monitor(pen),
            "chevron_left" => {
                pen.line(0.26, -0.56, -0.30, 0.0);
                pen.line(-0.30, 0.0, 0.26, 0.56);
            }
            "chevron_down" => {
                pen.line(-0.56, -0.26, 0.0, 0.30);
                pen.line(0.0, 0.30, 0.56, -0.26);
            }
            "swap" => {
                pen.line(-0.70, -0.36, 0.66, -0.36);
                pen.line(0.34, -0.68, 0.70, -0.36);
                pen.line(0.34, -0.04, 0.70, -0.36);
                pen.line(0.70, 0.36, -0.66, 0.36);
                pen.line(-0.34, 0.04, -0.70, 0.36);
                pen.line(-0.34, 0.68, -0.70, 0.36);
            }
            "eye" | "eye_off" => {
                pen.lens()?;
                pen.dot(0.0, 0.0, 0.26);
                if name == "eye_off" {
                    pen.line(-0.66, -0.66, 0.66, 0.66);
                }
            }
            "appearance" => draw_appearance(pen)?,
            "more" => {
                for x in [-0.56, 0.0, 0.56] {
                    pen.dot(x, 0.0, 0.15);
                }
            }
            "pencil" => {
                // 斜放的筆身、筆尖與尾端的橫線
                pen.line(-0.70, 0.70, -0.60, 0.26);
                pen.line(-0.70, 0.70, -0.26, 0.60);
                pen.line(-0.60, 0.26, 0.36, -0.70);
                pen.line(-0.26, 0.60, 0.70, -0.36);
                pen.line(0.36, -0.70, 0.70, -0.36);
                pen.line(0.12, -0.46, 0.46, -0.12);
            }
            "activity" => {
                pen.line(-0.86, 0.10, -0.42, 0.10);
                pen.line(-0.42, 0.10, -0.16, -0.62);
                pen.line(-0.16, -0.62, 0.18, 0.62);
                pen.line(0.18, 0.62, 0.42, 0.10);
                pen.line(0.42, 0.10, 0.86, 0.10);
            }
            "link" => {
                pen.arc_at(-0.30, 0.30, 0.34, 45.0, 225.0)?;
                pen.arc_at(0.30, -0.30, 0.34, 225.0, 405.0)?;
                pen.line(-0.30, 0.30, 0.30, -0.30);
            }
            "folder" => {
                // SF Symbols folder.fill：左上頁籤 + 圓角實心本體
                pen.round_rect(-0.82, -0.66, -0.06, -0.26, 0.14, true);
                pen.round_rect(-0.82, -0.44, 0.82, 0.66, 0.16, true);
            }
            "app_grid" => {
                // SF Symbols square.grid.2x2：四個圓角方塊
                for (l, t) in [(-0.78, -0.78), (0.10, -0.78), (-0.78, 0.10), (0.10, 0.10)] {
                    pen.round_rect(l, t, l + 0.68, t + 0.68, 0.18, false);
                }
            }
            "envelope" => {
                pen.round_rect(-0.82, -0.56, 0.82, 0.56, 0.14, false);
                pen.line(-0.74, -0.46, 0.0, 0.10);
                pen.line(0.0, 0.10, 0.74, -0.46);
            }
            _ => return crate::icons_time::draw_time_icon(pen, name),
        }
    }
    Ok(true)
}

impl IconPen<'_> {
    /// 以偏移圓心畫圓弧（座標皆為半徑倍率）。
    pub(crate) unsafe fn arc_at(
        &self,
        ox: f32,
        oy: f32,
        radius: f32,
        start_deg: f32,
        end_deg: f32,
    ) -> Result<(), RenderError> {
        let shifted = IconPen {
            ctx: self.ctx,
            gpu: self.gpu,
            stroke: self.stroke,
            brush: self.brush,
            cx: self.cx + self.r * ox,
            cy: self.cy + self.r * oy,
            r: self.r,
            sw: self.sw,
        };
        // SAFETY: 同 `arc`。
        unsafe { shifted.arc(radius, start_deg, end_deg) }
    }

    /// 「複製」圖示後方紙張的左上圓角。
    unsafe fn arc_corner(&self) -> Result<(), RenderError> {
        // SAFETY: 同 `arc`。
        unsafe { self.arc_at(-0.48, -0.54, 0.22, 180.0, 270.0) }
    }

    /// 眼睛外框（上下兩道弧線）。
    unsafe fn lens(&self) -> Result<(), RenderError> {
        // SAFETY: 同 `arc`。
        unsafe {
            self.arc_at(0.0, 0.62, 1.06, 216.0, 324.0)?;
            self.arc_at(0.0, -0.62, 1.06, 36.0, 144.0)
        }
    }
}

/// 螢幕外框與底座。
unsafe fn draw_monitor(pen: &IconPen<'_>) {
    // SAFETY: 由 `draw_action_icon` 在有效繪製階段呼叫。
    unsafe {
        pen.round_rect(-0.84, -0.68, 0.84, 0.40, 0.18, false);
        pen.line(0.0, 0.40, 0.0, 0.74);
        pen.line(-0.38, 0.76, 0.38, 0.76);
    }
}

unsafe fn draw_gear(pen: &IconPen<'_>) {
    let ring = D2D1_ELLIPSE {
        point: pen.pt(0.0, 0.0),
        radiusX: pen.r * 0.50,
        radiusY: pen.r * 0.50,
    };
    // SAFETY: 呼叫端位於有效繪製階段。
    unsafe {
        pen.ctx
            .DrawEllipse(&raw const ring, pen.brush, pen.sw, pen.stroke);
        for step in 0..8_u8 {
            let angle = f32::from(step) * std::f32::consts::FRAC_PI_4;
            let (sin, cos) = angle.sin_cos();
            pen.line(cos * 0.62, sin * 0.62, cos * 0.88, sin * 0.88);
        }
        pen.dot(0.0, 0.0, 0.14);
    }
}

unsafe fn draw_appearance(pen: &IconPen<'_>) -> Result<(), RenderError> {
    let radius = pen.r * 0.74;
    let ring = D2D1_ELLIPSE {
        point: pen.pt(0.0, 0.0),
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: 路徑幾何於本區塊建立、關閉並立即填色。
    unsafe {
        pen.ctx
            .DrawEllipse(&raw const ring, pen.brush, pen.sw, pen.stroke);
        let path = pen
            .gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("icon half", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("icon half open", &e))?;
        sink.BeginFigure(pen.pt(0.0, -0.74), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: pen.pt(0.0, 0.74),
            size: D2D_SIZE_F {
                width: radius,
                height: radius,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()
            .map_err(|e| classify_dx_error("icon half close", &e))?;
        pen.ctx.FillGeometry(&path, pen.brush, None);
    }
    Ok(())
}
