//! 畫出 [`crate::live_art`] 的圖形：唱片、封面、頻譜與連線紀錄。

#![allow(unsafe_code)]

use std::f32::consts::TAU;

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{D2D1_ELLIPSE, D2D1_ROUNDED_RECT, ID2D1DeviceContext};
use windows_numerics::{Matrix3x2, Vector2};

use super::{PaintResourceCache, draw_icon, make_brush};
use crate::RenderError;
use crate::device::SharedGpuDevice;
use crate::glass;
use crate::icons::IconSurface;
use crate::layout::DrawPrimitive;
use crate::live_art::{BAR_FULL, LiveArt, Ping};
use crate::photo::{PhotoImage, cover};
use crate::theme::ThemePalette;
use deskkit_common::ColorRgba;

/// 標籤直徑佔唱片的比例。
const LABEL_SHARE: f32 = 0.42;
/// 溝紋半徑佔唱片半徑的比例。
const GROOVES: [f32; 3] = [0.60, 0.74, 0.88];
/// 沒有聲音時每一條留下的高度 (DIP)。
const QUIET_BAR: f32 = 2.0;
/// 條寬佔一格的比例（寬 4、間距 3）。
const BAR_SHARE: f32 = 4.0 / 7.0;
/// 走勢縱軸至少涵蓋幾毫秒：很穩的連線畫成貼近底部的平線。
const LEAST_PING_SPAN: f32 = 12.0;

fn faded(c: ColorRgba, by: f32) -> ColorRgba {
    ColorRgba { a: c.a * by, ..c }
}

/// 每張圖共用的繪圖環境。
pub(super) struct Stage<'a> {
    pub ctx: &'a ID2D1DeviceContext,
    pub gpu: &'a SharedGpuDevice,
    pub resources: &'a PaintResourceCache,
    pub palette: &'a ThemePalette,
    pub surface: IconSurface,
}

impl Stage<'_> {
    /// # Safety
    /// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
    pub(super) unsafe fn draw(
        &self,
        art: &LiveArt,
        photo: Option<&PhotoImage>,
        p: &DrawPrimitive,
        corner: f32,
    ) -> Result<(), RenderError> {
        // SAFETY: 由呼叫端保證。
        unsafe {
            match art {
                LiveArt::Vinyl(turn) => self.vinyl(*turn, photo, p),
                LiveArt::Cover => self.cover(photo, p, corner),
                LiveArt::Bars(levels) => self.bars(levels, p),
                LiveArt::Pings(pings) => self.pings(pings, p),
            }
        }
    }

    /// 封面筆刷：填滿以 `(cx, cy)` 為中心、`side` 見方的格子，並繞中心轉 `turn` 圈。
    ///
    /// # Safety
    /// 同 [`Self::draw`]。
    unsafe fn cover_brush(
        &self,
        photo: &PhotoImage,
        (cx, cy): (f32, f32),
        side: f32,
        turn: f32,
    ) -> Result<windows::Win32::Graphics::Direct2D::ID2D1BitmapBrush1, RenderError> {
        let mut cache = self.resources.photo_bitmaps.borrow_mut();
        cache.evict_stale();
        // SAFETY: 由呼叫端保證。
        let brush = unsafe { cache.brush(self.ctx, photo)? };
        let (width, height) = photo.size();
        let (sx, sy, sw, sh) = cover(width, height, (side, side));
        let scale = side / sw.max(1.0);
        let (sin, cos) = (turn * TAU).sin_cos();
        let (mx, my) = (sx + sw * 0.5, sy + sh * 0.5);
        let transform = Matrix3x2 {
            M11: cos * scale,
            M12: sin * scale,
            M21: -sin * scale,
            M22: cos * scale,
            M31: cx - (mx * cos - my * sin) * scale,
            M32: cy - (mx * sin + my * cos) * scale,
        };
        // SAFETY: 由呼叫端保證；筆刷與轉換在呼叫期間有效。
        unsafe {
            brush.SetTransform(&raw const transform);
            brush.SetOpacity(1.0);
        }
        Ok(brush)
    }

    /// # Safety
    /// 同 [`Self::draw`]。
    unsafe fn icon(&self, (cx, cy): (f32, f32), side: f32) -> Result<(), RenderError> {
        let half = side * 0.5;
        // SAFETY: 由呼叫端保證。
        unsafe {
            draw_icon(
                self.ctx,
                self.gpu,
                self.resources,
                "music",
                D2D_RECT_F {
                    left: cx - half,
                    top: cy - half,
                    right: cx + half,
                    bottom: cy + half,
                },
                self.palette.text_secondary,
                self.surface,
            )
        }
    }

    /// # Safety
    /// 同 [`Self::draw`]。
    unsafe fn vinyl(
        &self,
        turn: f32,
        photo: Option<&PhotoImage>,
        p: &DrawPrimitive,
    ) -> Result<(), RenderError> {
        let side = p.width.min(p.height);
        let center = (p.x + p.width * 0.5, p.y + p.height * 0.5);
        let disc = |radius: f32| D2D1_ELLIPSE {
            point: Vector2 {
                X: center.0,
                Y: center.1,
            },
            radiusX: radius,
            radiusY: radius,
        };
        let (radius, label) = (side * 0.5, side * LABEL_SHARE * 0.5);
        let ink = self.palette.text_primary;
        // SAFETY: 由呼叫端保證；形狀都是區域變數。
        unsafe {
            let ctx = self.ctx;
            let face = make_brush(ctx, faded(ink, 0.08))?;
            ctx.FillEllipse(&disc(radius - 0.5), &face);
            let groove = make_brush(ctx, faded(self.palette.text_tertiary, 0.55))?;
            ctx.DrawEllipse(&disc(radius - 0.5), &groove, 1.0, None);
            for share in GROOVES {
                ctx.DrawEllipse(&disc(radius * share), &groove, 1.0, None);
            }
            if let Some(photo) = photo {
                let brush = self.cover_brush(photo, center, label * 2.0, turn)?;
                ctx.FillEllipse(&disc(label), &brush);
            } else {
                ctx.FillEllipse(&disc(label), &make_brush(ctx, faded(ink, 0.10))?);
                self.icon(center, label)?;
                // 沒有封面看不出在轉：標籤邊緣留一個記號
                let (sin, cos) = (turn * TAU).sin_cos();
                let mark = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: sin.mul_add(label * 0.80, center.0),
                        Y: cos.mul_add(-label * 0.80, center.1),
                    },
                    radiusX: 1.5,
                    radiusY: 1.5,
                };
                ctx.FillEllipse(
                    &raw const mark,
                    &make_brush(ctx, self.palette.text_secondary)?,
                );
                return Ok(());
            }
            // 中心孔
            let hole = (side * 0.022).clamp(1.5, 3.0);
            ctx.FillEllipse(
                &disc(hole),
                &make_brush(
                    ctx,
                    ColorRgba {
                        a: 1.0,
                        ..self.palette.surface_bg
                    },
                )?,
            );
        }
        Ok(())
    }

    /// # Safety
    /// 同 [`Self::draw`]。
    unsafe fn cover(
        &self,
        photo: Option<&PhotoImage>,
        p: &DrawPrimitive,
        corner: f32,
    ) -> Result<(), RenderError> {
        let center = (p.x + p.width * 0.5, p.y + p.height * 0.5);
        let rect = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: p.x,
                top: p.y,
                right: p.x + p.width,
                bottom: p.y + p.height,
            },
            radiusX: corner,
            radiusY: corner,
        };
        // SAFETY: 由呼叫端保證。
        unsafe {
            if let Some(photo) = photo {
                let side = p.width.max(p.height);
                let brush = self.cover_brush(photo, center, side, 0.0)?;
                self.ctx.FillRoundedRectangle(&raw const rect, &brush);
                Ok(())
            } else {
                let face = make_brush(self.ctx, faded(self.palette.text_primary, 0.08))?;
                self.ctx.FillRoundedRectangle(&raw const rect, &face);
                self.icon(center, p.width.min(p.height) * 0.42)
            }
        }
    }

    /// # Safety
    /// 同 [`Self::draw`]。
    unsafe fn bars(&self, levels: &[u8], p: &DrawPrimitive) -> Result<(), RenderError> {
        #[allow(clippy::cast_precision_loss)]
        let step = p.width / (levels.len().max(1) as f32 - (1.0 - BAR_SHARE));
        let width = step * BAR_SHARE;
        // 通透的卡片上強調色不一定看得清楚：改用這裡文字的顏色
        let color = if self.palette.place.is_some() {
            self.palette.text_primary
        } else {
            self.palette.accent
        };
        // SAFETY: 由呼叫端保證。
        unsafe {
            let brush = make_brush(self.ctx, color)?;
            for (at, level) in levels.iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let left = (at as f32).mul_add(step, p.x);
                let share = f32::from(*level) / f32::from(BAR_FULL);
                let height = (p.height - QUIET_BAR).mul_add(share, QUIET_BAR);
                let radius = (width * 0.5).min(height * 0.5);
                let bar = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left,
                        top: p.y + p.height - height,
                        right: left + width,
                        bottom: p.y + p.height,
                    },
                    radiusX: radius,
                    radiusY: radius,
                };
                self.ctx.FillRoundedRectangle(&raw const bar, &brush);
            }
        }
        Ok(())
    }

    /// 同色等寬的折線；沒有回應的那幾次在底線上畫一個警示色的點，線在那裡斷開。
    ///
    /// # Safety
    /// 同 [`Self::draw`]。
    unsafe fn pings(&self, pings: &[Ping], p: &DrawPrimitive) -> Result<(), RenderError> {
        let peak = pings
            .iter()
            .filter_map(|ping| match ping {
                Ping::Delay(ms) => Some(f32::from(*ms)),
                _ => None,
            })
            .fold(0.0_f32, f32::max);
        let span = (peak * 1.2).max(LEAST_PING_SPAN);
        let base = p.y + p.height - 3.0;
        let tall = p.height - 6.0;
        #[allow(clippy::cast_precision_loss)]
        let step = (p.width - 6.0) / (pings.len().max(2) - 1) as f32;
        let stroke = glass::chart_stroke(self.palette, true).min(1.75);
        // SAFETY: 由呼叫端保證。
        unsafe {
            let floor = make_brush(self.ctx, self.palette.separator)?;
            let line = make_brush(self.ctx, self.palette.text_secondary)?;
            let lost = make_brush(self.ctx, self.palette.warning)?;
            let at = |x: f32, y: f32| Vector2 { X: x, Y: y };
            self.ctx
                .DrawLine(at(p.x, base), at(p.x + p.width, base), &floor, 0.75, None);
            let mut last: Option<Vector2> = None;
            for (index, ping) in pings.iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let x = (index as f32).mul_add(step, p.x + 3.0);
                let dot = |y: f32, radius: f32| D2D1_ELLIPSE {
                    point: at(x, y),
                    radiusX: radius,
                    radiusY: radius,
                };
                match ping {
                    Ping::Unknown => last = None,
                    Ping::Lost => {
                        last = None;
                        self.ctx.FillEllipse(&dot(base, 2.5), &lost);
                    }
                    Ping::Delay(ms) => {
                        let here = at(x, base - tall * f32::from(*ms) / span);
                        if let Some(from) = last {
                            let round = self.resources.round_stroke.as_ref();
                            self.ctx.DrawLine(from, here, &line, stroke, round);
                        } else {
                            // 只有一筆也看得到
                            self.ctx.FillEllipse(&dot(here.Y, stroke * 0.5), &line);
                        }
                        last = Some(here);
                    }
                }
            }
        }
        Ok(())
    }
}
