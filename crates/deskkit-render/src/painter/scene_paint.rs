//! 帶參數圖示（[`SceneArt`]）的繪製：全部是自己畫的向量圖形，線寬一致、不發光、沒有陰影。

#![allow(unsafe_code)]

use std::f32::consts::{FRAC_PI_2, TAU};

use deskkit_common::ColorRgba;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED,
    D2D1_FIGURE_END_OPEN,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ELLIPSE, D2D1_ROUNDED_RECT, ID2D1DeviceContext, ID2D1PathGeometry,
};
use windows_numerics::Vector2;

use super::{PaintResourceCache, draw_text, icon_surface_for, make_brush, text_width};
use crate::RenderError;
use crate::device::{SharedGpuDevice, classify_dx_error};
use crate::layout::DrawPrimitive;
use crate::moon_bake::Ground;
use crate::scene_art::{Dial, Dots, Face, SECOND_REACH, SECOND_TAIL, SceneArt, sun_height};
use crate::theme::ThemePalette;

/// 方形錶面的圓角（相對邊長），呼應卡片的圓角。
const SQUARE_CORNER: f32 = 0.22;
/// 點的直徑佔格距的比例。
const DOT_FILL: f32 = 0.66;
/// 列首月份的寬度與字級 (DIP)。
const MONTH_LABEL: (f32, f32) = (20.0, deskkit_common::FONT_CAPTION_MIN_DIP);
/// 小於這個邊長的錶面只畫四個方位 (DIP)。
const SMALL_DIAL: f32 = 72.0;
/// 錶面數字的最小字級 (DIP)。
const NUMERAL_MIN: f32 = deskkit_common::FONT_CAPTION_MIN_DIP;

const fn fade(color: ColorRgba, alpha: f32) -> ColorRgba {
    ColorRgba {
        a: color.a * alpha,
        ..color
    }
}

/// 畫一個圖形所需的資源。
pub(super) struct Scene<'a> {
    pub ctx: &'a ID2D1DeviceContext,
    pub gpu: &'a SharedGpuDevice,
    pub resources: &'a PaintResourceCache,
    pub palette: &'a ThemePalette,
}

impl Scene<'_> {
    /// 在 `primitive` 的範圍內畫出 `art`。
    ///
    /// # Safety
    /// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
    pub(super) unsafe fn paint(
        &self,
        art: &SceneArt,
        primitive: &DrawPrimitive,
    ) -> Result<(), RenderError> {
        // SAFETY: 由呼叫端保證位於繪製區間內。
        unsafe {
            match art {
                SceneArt::Dial(dial) => self.dial(dial, primitive),
                SceneArt::Moon { phase, tilt_deg } => self.moon(*phase, *tilt_deg, primitive),
                SceneArt::SunArc { rise, set, now } => self.sun_arc((*rise, *set, *now), primitive),
                SceneArt::Dots(dots) => self.dots(*dots, primitive),
                SceneArt::DayBar { now, spans } => self.day_bar(*now, spans, primitive),
            }
        }
    }

    unsafe fn line(
        &self,
        from: Vector2,
        to: Vector2,
        width: f32,
        color: ColorRgba,
    ) -> Result<(), RenderError> {
        // SAFETY: 由呼叫端保證位於繪製區間內；筆刷由同一個 ctx 建立。
        unsafe {
            let brush = make_brush(self.ctx, color)?;
            let stroke = self.resources.round_stroke.as_ref();
            self.ctx.DrawLine(from, to, &brush, width, stroke);
        }
        Ok(())
    }

    unsafe fn dot(&self, at: Vector2, radius: f32, color: ColorRgba) -> Result<(), RenderError> {
        let shape = D2D1_ELLIPSE {
            point: at,
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: 由呼叫端保證位於繪製區間內；shape 為區域變數。
        unsafe {
            let brush = make_brush(self.ctx, color)?;
            self.ctx.FillEllipse(&raw const shape, &brush);
        }
        Ok(())
    }

    /// 以 `center` 為中心的一行字。
    unsafe fn label(
        &self,
        text: &str,
        center: Vector2,
        (size, weight): (f32, u16),
        color: ColorRgba,
    ) -> Result<(), RenderError> {
        let half = text_width(self.gpu, self.resources, text, size, weight, true) * 0.5 + 2.0;
        let rect = D2D_RECT_F {
            left: center.X - half,
            top: center.Y - size * 0.75,
            right: center.X + half,
            bottom: center.Y + size * 0.75,
        };
        // SAFETY: 由呼叫端保證位於繪製區間內。
        unsafe {
            draw_text(
                self.ctx,
                self.gpu,
                self.resources,
                text,
                size,
                weight,
                true,
                false,
                rect,
                color,
                1,
            )
        }
    }

    /// 折線或封閉圖形；同一個幾何一次畫完，半透明的顏色不會疊出亮點。
    unsafe fn path(
        &self,
        points: impl IntoIterator<Item = Vector2>,
        closed: bool,
    ) -> Result<ID2D1PathGeometry, RenderError> {
        // SAFETY: 路徑幾何於本區塊建立並關閉，之後只讀取。
        unsafe {
            let path = self
                .gpu
                .d2d_factory
                .CreatePathGeometry()
                .map_err(|e| classify_dx_error("scene path", &e))?;
            let sink = path
                .Open()
                .map_err(|e| classify_dx_error("scene path open", &e))?;
            let mut points = points.into_iter();
            if let Some(first) = points.next() {
                let (begin, end) = if closed {
                    (D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED)
                } else {
                    (D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN)
                };
                sink.BeginFigure(first, begin);
                for point in points {
                    sink.AddLine(point);
                }
                sink.EndFigure(end);
            }
            sink.Close()
                .map_err(|e| classify_dx_error("scene path close", &e))?;
            Ok(path.into())
        }
    }

    // ---- 錶面 ----

    unsafe fn dial(&self, dial: &Dial, p: &DrawPrimitive) -> Result<(), RenderError> {
        let side = p.width.min(p.height);
        let center = Vector2 {
            X: p.x + p.width * 0.5,
            Y: p.y + p.height * 0.5,
        };
        let radius = side * 0.5 - 1.0;
        let small = side < SMALL_DIAL;
        let palette = &self.dial_ink(dial.night);
        // 12 點鐘方向為 0，順時針
        let at = |turn: f32, distance: f32| {
            let (sin, cos) = (turn * TAU).sin_cos();
            Vector2 {
                X: center.X + sin * distance,
                Y: center.Y - cos * distance,
            }
        };
        // 有底色的錶面，刻度離邊緣遠一點
        let inset = if dial.night.is_some() { 0.91 } else { 1.0 };
        // SAFETY: 由呼叫端保證位於繪製區間內；圖形結構皆為區域變數。
        unsafe {
            self.city_plate(dial, center, radius)?;
            match dial.face {
                Face::Digits => return self.digits(*dial, center, radius * inset, palette),
                Face::Square => {
                    for tick in 0..60_u8 {
                        let hour = tick % 5 == 0;
                        if small && !hour {
                            continue;
                        }
                        let turn = f32::from(tick) / 60.0;
                        let edge = square_edge(turn, radius * inset);
                        let length = radius * if hour { 0.13 } else { 0.06 };
                        // 小錶面沒有數字：四個方位用粗而深的刻度，一眼看出是時鐘
                        let quarter = tick % 15 == 0;
                        let (length, width, color) = if small && quarter {
                            (radius * 0.24, 2.6, fade(palette.text_primary, 0.95))
                        } else if small {
                            (radius * 0.15, 1.8, palette.text_secondary)
                        } else if hour {
                            let width = (radius * 0.030).clamp(1.8, 2.6);
                            (length, width, palette.text_secondary)
                        } else {
                            (length, 1.0, palette.text_tertiary)
                        };
                        self.line(at(turn, edge - 1.0), at(turn, edge - length), width, color)?;
                    }
                    let numeral = radius * 0.25;
                    if numeral >= NUMERAL_MIN {
                        for (turn, text) in [(0.0, "12"), (0.25, "3"), (0.5, "6"), (0.75, "9")] {
                            let place = at(turn, radius * 0.66);
                            self.label(text, place, (numeral, 400), palette.text_secondary)?;
                        }
                    }
                }
                Face::Simple => {
                    // 一圈安靜的細框；有底色的城市錶面已經有邊
                    let ringed = dial.night.is_none();
                    if ringed {
                        let width = (radius * 0.016).clamp(1.2, 1.6);
                        let ring = D2D1_ELLIPSE {
                            point: center,
                            radiusX: radius - width * 0.5,
                            radiusY: radius - width * 0.5,
                        };
                        let brush = make_brush(self.ctx, fade(palette.text_primary, 0.42))?;
                        self.ctx.DrawEllipse(&raw const ring, &brush, width, None);
                    }
                    for hour in 0..12_u8 {
                        // 直徑至少 3.4 與 2.6 DIP：最小的錶面也看得出十二個點
                        let (dot, color) = if hour % 3 == 0 {
                            let ink = fade(palette.text_primary, 0.95);
                            ((radius * 0.045).clamp(1.7, 3.6), ink)
                        } else {
                            let ink = palette.text_secondary;
                            ((radius * 0.028).clamp(1.3, 2.4), ink)
                        };
                        // 外框與點之間留出空隙
                        let edge = if ringed { 0.885 } else { 0.92 };
                        let place = at(f32::from(hour) / 12.0, radius * edge - dot);
                        self.dot(place, dot, color)?;
                    }
                }
            }
            self.hands(*dial, radius, palette, &at)
        }
    }

    /// 城市錶面的墨色：白天是淺底深字，夜晚是深底淺字；沒有底色時沿用卡片的顏色。
    fn dial_ink(&self, night: Option<bool>) -> ThemePalette {
        let mut palette = *self.palette;
        let Some(night) = night.filter(|_| self.has_plate()) else {
            return palette;
        };
        let ink = if night {
            ColorRgba::new(1.0, 1.0, 1.0, 1.0)
        } else {
            ColorRgba::new(0.10, 0.11, 0.13, 1.0)
        };
        palette.text_primary = ink;
        palette.text_secondary = fade(ink, 0.72);
        palette.text_tertiary = fade(ink, 0.42);
        palette
    }

    /// 錶面能不能有自己的底色：全透明的卡片與高對比不能，改以外框分辨。
    fn has_plate(&self) -> bool {
        !self.palette.high_contrast && self.palette.clear < 0.5
    }

    /// 城市錶面的底：白天淺色、夜晚深色。全透明時白天是細框，夜晚是淡淡的底色。
    unsafe fn city_plate(
        &self,
        dial: &Dial,
        center: Vector2,
        radius: f32,
    ) -> Result<(), RenderError> {
        let Some(night) = dial.night else {
            return Ok(());
        };
        let palette = self.palette;
        let corner = if dial.face == Face::Square {
            radius * 2.0 * SQUARE_CORNER
        } else {
            radius
        };
        let shape = |inset: f32| D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: center.X - radius + inset,
                top: center.Y - radius + inset,
                right: center.X + radius - inset,
                bottom: center.Y + radius - inset,
            },
            radiusX: corner - inset,
            radiusY: corner - inset,
        };
        let fill = match (self.has_plate(), night) {
            (true, true) => Some(ColorRgba::new(0.09, 0.10, 0.13, 0.94)),
            (true, false) => Some(ColorRgba::new(0.96, 0.96, 0.97, 0.96)),
            (false, true) if !palette.high_contrast => Some(fade(palette.text_primary, 0.20)),
            _ => None,
        };
        let line = match (self.has_plate(), night) {
            (false, true) if palette.high_contrast => 3.0,
            (false, true) => 0.0,
            _ => 1.0,
        };
        // SAFETY: 由呼叫端保證位於繪製區間內；圖形結構皆為區域變數。
        unsafe {
            if let Some(fill) = fill {
                let brush = make_brush(self.ctx, fill)?;
                let plate = shape(0.0);
                self.ctx.FillRoundedRectangle(&raw const plate, &brush);
            }
            if line > 0.0 {
                let color = if self.has_plate() {
                    fade(palette.text_primary, 0.16)
                } else {
                    palette.text_secondary
                };
                let brush = make_brush(self.ctx, color)?;
                let ring = shape(line * 0.5);
                self.ctx
                    .DrawRoundedRectangle(&raw const ring, &brush, line, None);
            }
        }
        Ok(())
    }

    unsafe fn hands(
        &self,
        dial: Dial,
        radius: f32,
        palette: &ThemePalette,
        at: &dyn Fn(f32, f32) -> Vector2,
    ) -> Result<(), RenderError> {
        let ink = ColorRgba {
            a: 1.0,
            ..palette.text_primary
        };
        let second = dial.second.map(f32::from);
        // 分針停在整分：每一秒只有秒針移動，要重畫的範圍才小（見 [`Dial::second_hand_area`]）
        let minute = f32::from(dial.minute);
        let hour = (f32::from(dial.hour % 12) + minute / 60.0) / 12.0;
        let widths = match dial.face {
            Face::Simple => (0.066, 0.042),
            _ => (0.052, 0.036),
        };
        // SAFETY: 由呼叫端保證位於繪製區間內。
        unsafe {
            let wide = (radius * widths.0).clamp(2.4, 7.0);
            let thin = (radius * widths.1).clamp(1.7, 4.5);
            self.line(at(hour, 0.0), at(hour, radius * 0.50), wide, ink)?;
            let turn = minute / 60.0;
            self.line(at(turn, 0.0), at(turn, radius * 0.72), thin, ink)?;
            if let Some(second) = second {
                let turn = second / 60.0;
                let from = at(turn, -radius * SECOND_TAIL);
                let to = at(turn, radius * SECOND_REACH);
                // 與「圓形時鐘」的秒針同色，比分針細得多
                let width = (radius * 0.016).clamp(1.0, 1.8);
                self.line(from, to, width, palette.danger)?;
            }
            let hub = (radius * 0.055).clamp(2.0, 5.0);
            self.dot(at(0.0, 0.0), hub, ink)?;
            if second.is_some() {
                self.dot(at(0.0, 0.0), hub * 0.5, palette.danger)?;
            }
        }
        Ok(())
    }

    /// 中央數字，外圈 60 格刻度走到目前的分（顯示秒時走到目前的秒）。
    unsafe fn digits(
        &self,
        dial: Dial,
        center: Vector2,
        radius: f32,
        palette: &ThemePalette,
    ) -> Result<(), RenderError> {
        let reached = dial.second.unwrap_or(dial.minute);
        // SAFETY: 由呼叫端保證位於繪製區間內。
        unsafe {
            for tick in 0..60_u8 {
                let now = tick == reached;
                let length = radius * if tick % 5 == 0 { 0.15 } else { 0.10 };
                let color = if now {
                    palette.accent
                } else if tick < reached {
                    palette.text_primary
                } else {
                    palette.text_tertiary
                };
                let (sin, cos) = (f32::from(tick) / 60.0 * TAU).sin_cos();
                let point = |distance: f32| Vector2 {
                    X: center.X + sin * distance,
                    Y: center.Y - cos * distance,
                };
                let width = (radius * 0.030).clamp(1.0, 2.6);
                self.line(point(radius - 1.0), point(radius - length), width, color)?;
            }
            let hour = match dial.afternoon {
                Some(_) if dial.hour % 12 == 0 => 12,
                Some(_) => dial.hour % 12,
                None => dial.hour,
            };
            let text = if dial.afternoon.is_some() {
                format!("{hour}:{:02}", dial.minute)
            } else {
                format!("{hour:02}:{:02}", dial.minute)
            };
            let mut size = radius * 0.62;
            let room = radius * 1.56;
            let width = text_width(self.gpu, self.resources, &text, size, 600, true);
            if width > room {
                size *= room / width;
            }
            self.label(&text, center, (size, 600), palette.text_primary)?;
            if let Some(afternoon) = dial.afternoon.filter(|_| radius * 2.0 >= SMALL_DIAL) {
                let place = Vector2 {
                    X: center.X,
                    Y: center.Y - size * 0.78,
                };
                let size = (radius * 0.18).max(NUMERAL_MIN);
                let text = if afternoon { "下午" } else { "上午" };
                self.label(text, place, (size, 500), palette.text_secondary)?;
            }
        }
        Ok(())
    }

    // ---- 月亮 ----

    unsafe fn moon(&self, phase: f32, tilt_deg: f32, p: &DrawPrimitive) -> Result<(), RenderError> {
        let palette = self.palette;
        if !palette.high_contrast {
            // 全透明的卡片底下是照片：夜側只留一點反照，不墊任何底色
            let ground = if icon_surface_for(palette).light_surface && palette.clear < 0.5 {
                Ground::Light
            } else {
                Ground::Dark
            };
            let mut moons = self.resources.moons.borrow_mut();
            // SAFETY: 由呼叫端保證位於繪製區間內。
            return unsafe { moons.draw(self.ctx, p, (phase, tilt_deg), ground) };
        }
        // 高對比只用文字的顏色：實心的亮面與外框
        let radius = p.width.min(p.height) * 0.5 - 0.75;
        let center = Vector2 {
            X: p.x + p.width * 0.5,
            Y: p.y + p.height * 0.5,
        };
        let (sin, cos) = tilt_deg.to_radians().sin_cos();
        let place = |x: f32, y: f32| Vector2 {
            X: center.X + radius * (x * cos - y * sin),
            Y: center.Y + radius * (x * sin + y * cos),
        };
        let disc = D2D1_ELLIPSE {
            point: center,
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: 由呼叫端保證位於繪製區間內；幾何只在本區塊使用。
        unsafe {
            let brush = make_brush(self.ctx, palette.text_primary)?;
            let lit = self.path(lit_outline(phase, &place), true)?;
            self.ctx.FillGeometry(&lit, &brush, None);
            self.ctx.DrawEllipse(&raw const disc, &brush, 1.0, None);
        }
        Ok(())
    }

    // ---- 日出日落 ----

    unsafe fn sun_arc(
        &self,
        (rise, set, now): (f32, f32, f32),
        p: &DrawPrimitive,
    ) -> Result<(), RenderError> {
        /// 太陽的半徑 (DIP)。
        const SUN: f32 = 5.5;
        const STEPS: u16 = 96;
        // 放不下太陽的範圍不畫，才不會畫到框外
        if p.width < 4.0 * SUN || p.height < 4.0 * SUN {
            return Ok(());
        }
        let palette = self.palette;
        let surface = icon_surface_for(palette);
        // 暖黃的太陽；淺色卡片上深一些才看得清楚
        let sun_color = if palette.high_contrast {
            palette.text_primary
        } else if surface.light_surface {
            ColorRgba::new(0.93, 0.55, 0.05, 1.0)
        } else {
            ColorRgba::new(1.0, 0.80, 0.33, 1.0)
        };
        let (left, width) = (p.x + SUN, p.width - 2.0 * SUN);
        let level = |height: f32| p.y + SUN + (p.height - 2.0 * SUN) * (1.0 - height) * 0.5;
        let horizon = level(sun_height(rise, set, now).1);
        let place = |at: f32| Vector2 {
            X: left + width * at,
            Y: level(sun_height(rise, set, at).0),
        };
        let span = |from: f32, to: f32| {
            (0..=STEPS).map(move |i| from + (to - from) * f32::from(i) / f32::from(STEPS))
        };
        // SAFETY: 由呼叫端保證位於繪製區間內；圖形結構皆為區域變數。
        unsafe {
            let ground = |x: f32| Vector2 { X: x, Y: horizon };
            self.line(
                ground(p.x),
                ground(p.x + p.width),
                1.0,
                palette.text_tertiary,
            )?;
            let stroke = self.resources.round_stroke.as_ref();
            // 走過的部分較明顯，還沒走到的較淡；線寬相同
            let passed = now.clamp(rise, set);
            let ahead = fade(palette.text_primary, 0.42);
            for (from, to, color) in [(passed, set, ahead), (rise, passed, sun_color)] {
                if to - from > 0.001 {
                    let part = self.path(span(from, to).map(place), false)?;
                    let brush = make_brush(self.ctx, color)?;
                    self.ctx.DrawGeometry(&part, &brush, 2.0, stroke);
                }
            }
            // 夜晚的兩段：同寬的短虛線，長度依實際走過的距離切
            let brush = make_brush(self.ctx, ahead)?;
            for (from, to) in [(0.0, rise), (set, 1.0)] {
                let points: Vec<Vector2> = span(from, to).map(place).collect();
                for dash in dashes(&points, 3.0, 5.0) {
                    let dash = self.path(dash, false)?;
                    self.ctx.DrawGeometry(&dash, &brush, 2.0, stroke);
                }
            }
            let sun = place(now);
            // 地平線以下的太陽變暗
            let color = if (rise..=set).contains(&now) {
                sun_color
            } else {
                fade(sun_color, 0.45)
            };
            self.dot(sun, SUN, color)?;
        }
        Ok(())
    }

    // ---- 點陣 ----

    unsafe fn dots(&self, dots: Dots, p: &DrawPrimitive) -> Result<(), RenderError> {
        let palette = self.palette;
        // 放不下月份的寬度時只畫點
        let labels = dots.labels && p.width > MONTH_LABEL.0 * 2.0;
        let gutter = if labels { MONTH_LABEL.0 } else { 0.0 };
        let (columns, rows) = (f32::from(dots.columns), f32::from(dots.rows));
        let width = p.width - gutter;
        let size = (width / columns).min(p.height / rows) * DOT_FILL;
        // 只有一列時每一格是直立的長條
        let tall = if dots.rows == 1 { p.height } else { size };
        // 頭尾的點貼齊邊緣
        let step = |length: f32, size: f32, count: f32| {
            if count > 1.0 {
                (length - size) / (count - 1.0)
            } else {
                0.0
            }
        };
        let (across, down) = (step(width, size, columns), step(p.height, tall, rows));
        let ahead = if palette.high_contrast {
            palette.text_tertiary
        } else {
            fade(palette.text_primary, 0.20)
        };
        // SAFETY: 由呼叫端保證位於繪製區間內；圖形結構皆為區域變數。
        unsafe {
            let brushes = [
                make_brush(self.ctx, palette.text_secondary)?,
                make_brush(self.ctx, palette.accent)?,
                make_brush(self.ctx, ahead)?,
            ];
            for (at, (column, row)) in (0_u16..).zip(dots.cells()) {
                let left = p.x + gutter + across * f32::from(column);
                let top = p.y + down * f32::from(row);
                let kind = match at.cmp(&dots.done) {
                    std::cmp::Ordering::Less => 0,
                    std::cmp::Ordering::Equal => 1,
                    std::cmp::Ordering::Greater => 2,
                };
                // 今天的點大一圈：最密的點陣裡也找得到
                let extra = if kind == 1 && dots.rows > 1 {
                    size * 0.18
                } else {
                    0.0
                };
                let shape = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: left - extra,
                        top: top - extra,
                        right: left + size + extra,
                        bottom: top + tall + extra,
                    },
                    radiusX: size * 0.5 + extra,
                    radiusY: size * 0.5 + extra,
                };
                if palette.high_contrast && kind == 2 {
                    self.ctx
                        .DrawRoundedRectangle(&raw const shape, &brushes[2], 1.0, None);
                } else {
                    self.ctx
                        .FillRoundedRectangle(&raw const shape, &brushes[kind]);
                }
            }
            if labels {
                for month in 1..=dots.rows {
                    let center = Vector2 {
                        X: p.x + MONTH_LABEL.0 * 0.36,
                        Y: p.y + down * f32::from(month - 1) + tall * 0.5,
                    };
                    let color = palette.text_secondary;
                    self.label(&month.to_string(), center, (MONTH_LABEL.1, 500), color)?;
                }
            }
        }
        Ok(())
    }

    // ---- 時段 ----

    unsafe fn day_bar(
        &self,
        now: f32,
        spans: &[(f32, f32)],
        p: &DrawPrimitive,
    ) -> Result<(), RenderError> {
        /// 條的粗細 (DIP)。
        const BAR: f32 = 5.0;
        let palette = self.palette;
        let middle = p.y + p.height * 0.5;
        let bar = |from: f32, to: f32| D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: p.x + p.width * from,
                top: middle - BAR * 0.5,
                right: p.x + p.width * to,
                bottom: middle + BAR * 0.5,
            },
            radiusX: BAR * 0.5,
            radiusY: BAR * 0.5,
        };
        // SAFETY: 由呼叫端保證位於繪製區間內；圖形結構皆為區域變數。
        unsafe {
            let track = bar(0.0, 1.0);
            if palette.high_contrast {
                let brush = make_brush(self.ctx, palette.text_primary)?;
                self.ctx
                    .DrawRoundedRectangle(&raw const track, &brush, 1.0, None);
            } else {
                let brush = make_brush(self.ctx, palette.gauge_track)?;
                self.ctx.FillRoundedRectangle(&raw const track, &brush);
            }
            let fill = make_brush(self.ctx, palette.text_secondary)?;
            for (from, to) in spans {
                let shape = bar(*from, *to);
                self.ctx.FillRoundedRectangle(&raw const shape, &fill);
            }
            let x = p.x + (p.width * now).clamp(1.0, p.width - 1.0);
            let point = |y: f32| Vector2 { X: x, Y: y };
            let (top, bottom) = (point(p.y + 1.0), point(p.y + p.height - 1.0));
            self.line(top, bottom, 1.5, palette.accent)
        }
    }
}

/// 由中心朝 `turn` 方向走到圓角方形邊緣的距離。
fn square_edge(turn: f32, half: f32) -> f32 {
    let (sin, cos) = (turn * TAU).sin_cos();
    let (x, y) = (sin.abs(), cos.abs());
    let corner = half * 2.0 * SQUARE_CORNER;
    let straight = half / x.max(y);
    let inner = half - corner;
    if (straight * x).min(straight * y) <= inner {
        return straight;
    }
    // 落在圓角上：與圓心 (inner, inner)、半徑 corner 的圓相交
    let along = inner * (x + y);
    let off = 2.0 * inner * inner - corner * corner;
    along + (along * along - off).max(0.0).sqrt()
}

/// 亮面的輪廓：一側是半圓，另一側是橢圓形的明暗界線。
///
/// 盈月（0 到 0.5）亮在右邊，虧月亮在左邊。
fn lit_outline(phase: f32, place: &impl Fn(f32, f32) -> Vector2) -> Vec<Vector2> {
    const STEPS: u8 = 48;
    let waxing = phase <= 0.5;
    let side = if waxing { 1.0 } else { -1.0 };
    // 界線的橫半徑：1 為朔（與亮側的邊緣重合）、0 為弦、-1 為望
    let bulge = (phase * TAU).cos();
    let angle = |i: u8| (f32::from(i) / f32::from(STEPS)).mul_add(2.0, -1.0) * FRAC_PI_2;
    let limb = (0..=STEPS).map(|i| {
        let (sin, cos) = angle(i).sin_cos();
        place(side * cos, sin)
    });
    let edge = (0..=STEPS).rev().map(|i| {
        let (sin, cos) = angle(i).sin_cos();
        place(side * cos * bulge, sin)
    });
    limb.chain(edge).collect()
}

/// 把折線切成長 `on`、間隔 `off` 的小段。
fn dashes(points: &[Vector2], on: f32, off: f32) -> Vec<Vec<Vector2>> {
    let mut out: Vec<Vec<Vector2>> = Vec::new();
    let mut walked = 0.0_f32;
    let mut drawing = false;
    for pair in points.windows(2) {
        let inside = walked.rem_euclid(on + off) >= off;
        if inside {
            if !drawing {
                out.push(vec![pair[0]]);
            }
            if let Some(last) = out.last_mut() {
                last.push(pair[1]);
            }
        }
        drawing = inside;
        walked += (pair[1].X - pair[0].X).hypot(pair[1].Y - pair[0].Y);
    }
    out
}
